//! The tile cache: every tile and document fetched, decoded, by address.
//!
//! Drawing never waits. [`get`] answers what the cache holds and, for an address it doesn't hold
//! yet, starts fetching it; when the bytes arrive they are decoded, [`generation`] goes up and
//! the waker (the app's repaint) is called, so the map draws again with the new tile. Exports
//! and the command line, which can't draw a half-loaded map, [`wait`] for the fetches first.
//!
//! Tiles are fetched a limited number at a time from each server, the newest request first (the
//! view the user is looking at now, not the one they panned away from), and a waiting tile the
//! map stopped asking for is dropped unfetched ([`crate::schedule`]). Natively they are fetched on
//! worker threads; the browser app installs its own fetcher with [`set_fetcher`].

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rustgis_data::diagnostics::Capture;
use tiny_skia::Pixmap;
use web_time::{Duration, Instant};

use crate::failure::Failure;
use crate::mvt;
use crate::schedule::{Queue, Waiting};

/// What a fetched address is decoded as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// A PNG, JPEG or WebP tile.
    Image,
    /// A Mapbox Vector Tile.
    Vector,
    /// A JSON document (a style or TileJSON).
    Json,
}

/// A decoded fetch.
pub enum Payload {
    Image(Pixmap),
    Vector(mvt::Tile),
    Json(serde_json::Value),
    /// No content (a 204, or an empty body): nothing to draw.
    Empty,
}

/// What the cache knows about an address.
#[derive(Clone)]
pub enum State {
    Ready(Arc<Payload>),
    Pending,
    Failed(String),
}

/// Called once with a fetch's bytes or error.
pub type Done = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

/// Bytes and the actual effective origin observed by a replacement transport.
#[derive(Debug)]
pub struct Fetched {
    pub bytes: Vec<u8>,
    pub validators: Validators,
    pub origin: crate::address::Origin,
}
/// Validators visible on one HTTP response. Browsers see ETag only when CORS exposes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Validators {
    /// Compare a later range with this file's first response. A missing validator
    /// cannot confirm a previously visible one. With neither, the file is unchecked.
    pub(crate) fn same_file(&self, later: &Self) -> bool {
        if self.etag.is_some() {
            self.etag == later.etag
        } else if self.last_modified.is_some() {
            self.last_modified == later.last_modified
        } else {
            true
        }
    }

    /// Weak ETags cannot establish byte identity. Last-Modified is the fallback, with the
    /// server's timestamp resolution; neither header is invented when it is absent or hidden.
    pub fn from_headers(etag: Option<&str>, last_modified: Option<&str>) -> Self {
        Self {
            etag: etag
                .map(str::trim)
                .filter(|v| {
                    v.strip_prefix('"')
                        .and_then(|v| v.strip_suffix('"'))
                        .is_some_and(|v| v.bytes().all(|b| b == b'!' || (b >= b'#' && b != 0x7f)))
                })
                .map(str::to_string),
            last_modified: last_modified.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string),
        }
    }
}

/// A policy-aware fetch completes once with bytes and their final provenance, or an error.
pub type FetchedDone = Box<dyn FnOnce(Result<Fetched, String>) + Send>;
/// Called once with a download's bytes or what is known of its failure (#509).
pub type DoneDetailed = Box<dyn FnOnce(Result<Vec<u8>, Failure>) + Send>;
/// A fetch's failure as [`FetchedDone`] has it, with the transport's network cause when it knows
/// one (the native workers' timeouts and failed connections): for a remote read's typed error.
pub(crate) type Caused = (String, Option<rustgis_data::source::remote::Transport>);
/// A policy-aware fetch completing with its failure's network cause ([`Caused`]).
pub(crate) type CausedDone = Box<dyn FnOnce(Result<Fetched, Caused>) + Send>;
// The carrier lives with source I/O so lower-layer workers inherit the same context.
pub use rustgis_data::source::remote::{Still, check_still, current_still, with_optional_still, with_still};
fn check_current() -> Result<(), String> {
    check_still(&current_still())
}

/// How far a whole download has come, for whoever started it (the app's status bar): the bytes
/// read so far, and the total once the server said it (`Content-Length`; 0 while unknown). A file
/// of several parts (a Shapefile's) adds each part's total as it starts. The bytes are those
/// decoded, so a compressed answer may pass its total. Counted natively only.
#[derive(Debug, Default)]
pub struct Progress {
    /// Bytes read.
    pub done: AtomicU64,
    /// Bytes expected, or 0 while unknown.
    pub total: AtomicU64,
}

impl Progress {
    /// The bytes read so far.
    pub fn received(&self) -> u64 {
        self.done.load(Ordering::Relaxed)
    }

    /// The part read, 0 to 1, once the total is known.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.received() as f64 / total as f64).min(1.0) as f32)
    }
}

thread_local! { static PROGRESS: std::cell::RefCell<Option<Arc<Progress>>> = const { std::cell::RefCell::new(None) }; }

/// Runs `f` with downloads it starts counting into `progress` (taken along to their threads, as
/// the request's [`Still`] is).
pub fn with_progress<T>(progress: Option<Arc<Progress>>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Arc<Progress>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PROGRESS.with(|p| *p.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(PROGRESS.with(|p| p.replace(progress)));
    f()
}

/// What downloads started here count into ([`with_progress`]): for a download of several requests
/// started later, to count into the same.
pub fn current_progress() -> Option<Arc<Progress>> {
    PROGRESS.with(|p| p.borrow().clone())
}

/// Only a live request's failure describes the shared resource. A dropped or retired read
/// must let the next caller retry immediately under its own authority, without classifying cancellation by error text.
/// So must a read given up at a data cube summary's overall time limit, known by its fetcher's
/// record ([`is_past_read_limit`]), not its words: that limit is the summary's, not the file's, so a read without it (the map's) isn't refused
/// with the summary's error for a cooldown (#3883).
pub(crate) fn keep_failure(message: &str, still: &Option<Still>) -> bool {
    message != DROPPED && !(read_time_limit(still).is_some() && is_past_read_limit(message)) && check_still(still).is_ok()
}

/// The failures given at a read's overall time limit, as the fetcher gave them
/// ([`note_past_read_limit`]): at most this many, the oldest let go first.
const PAST_LIMIT_KEPT: usize = 64;

fn past_limit_failures() -> &'static Mutex<std::collections::VecDeque<String>> {
    static F: OnceLock<Mutex<std::collections::VecDeque<String>>> = OnceLock::new();
    F.get_or_init(Mutex::default)
}

/// Records `message`, exactly as the fetcher answers it (redacted, its address named), as a read's
/// failure at its overall time limit ([`past_read_limit`]). The failure is then known by what it
/// is, not by its words, which redaction may have changed (a login's password that is also a
/// word of the reason) (#3883).
pub fn note_past_read_limit(message: &str) {
    let mut kept = past_limit_failures().lock().unwrap_or_else(|e| e.into_inner());
    if kept.iter().any(|m| m == message) {
        return;
    }
    if kept.len() >= PAST_LIMIT_KEPT {
        kept.pop_front();
    }
    kept.push_back(message.to_string());
}

/// Whether `message` is a read's failure at its overall time limit, as its fetcher recorded it
/// ([`note_past_read_limit`]), or that failure with more said around it: one the readers that go
/// on past a failed document (counting it unread) or a failed `HEAD` (reading the file anyway)
/// give as the read's error instead, as the summary's limit is reached (#3883).
pub(crate) fn is_past_read_limit(message: &str) -> bool {
    past_limit_failures().lock().unwrap_or_else(|e| e.into_inner()).iter().any(|m| message.contains(m.as_str()))
}

/// Shared cache callbacks retain their caller across ready hits and loading waiters. A loader
/// may narrow that lifetime, but cannot replace it when the callback starts another read.
pub(crate) fn caller_callback<T: Send + 'static>(
    then: Box<dyn FnOnce(Result<T, String>) + Send>,
) -> Box<dyn FnOnce(Result<T, String>) + Send> {
    let still = current_still();
    Box::new(move |result| {
        with_optional_still(still, || {
            then(check_still(&current_still()).and(result));
        });
    })
}

/// A waiter's retry belongs to that request, independently of the shared loader that wakes it.
/// Every subsequent stage still checks this captured lifetime and its own network ceiling.
pub(crate) fn caller_retry<T: Send + 'static>(
    then: Box<dyn FnOnce(Result<T, String>) + Send>,
) -> Box<dyn FnOnce(Result<T, String>) + Send> {
    let still = current_still();
    Box::new(move |result| {
        rustgis_data::source::remote::with_captured_still(still, || {
            then(check_still(&current_still()).and(result));
        });
    })
}

type Fetcher = Box<dyn Fn(String, crate::address::Reach, FetchedDone, &'static [u16]) + Send + Sync>;
/// Hands back a decoded picture: [`RAW`] pixels, or the encoded bytes it was given when it
/// couldn't decode them (they are decoded here then).
pub type Decoded = Box<dyn FnOnce(Result<Vec<u8>, Vec<u8>>) + Send>;
type ImageDecoder = Box<dyn Fn(Vec<u8>, Decoded) + Send + Sync>;

/// Bytes the cache keeps before dropping the least recently used entries.
const BUDGET: usize = if cfg!(target_arch = "wasm32") { 160 << 20 } else { 384 << 20 };
/// A failed address is tried again after this long.
pub const RETRY: Duration = Duration::from_secs(60);
/// How long a read of more than 1 MiB (a big tile of a slow server, #2570) may take in all, where
/// a map tile has 30 seconds. The longest any caller waits for one: a COG window's first batch of
/// four bands or more waits 420 seconds (the engine's `batch_wait`: `WINDOW_WAIT` and `BAND_WAIT`;
/// an engine test holds the two together). The others give up at or before that: two minutes for a
/// header, one band, a raster in place or a remote file, five minutes for a Tessera read, and a
/// map's tile layer has nobody waiting. Keep it no less than the longest wait, no more.
pub const LONG_READ: Duration = Duration::from_secs(420);
/// The largest tile or document fetched.
pub const MAX_BYTES: usize = 16 << 20;
/// The error a fetcher gives a request it dropped unfetched (the view moved on): the address is
/// forgotten rather than failed, so it is fetched again when it is next wanted.
pub const DROPPED: &str = "dropped: the view moved on";

/// What a native body's read given up for its request's `Still` says (a download's Cancel): a
/// cancel, not a failure, so it stays out of the network history as [`DROPPED`] does.
pub(crate) const CANCELLED_READ: &str = "cancelled while it was read";
/// The end of a fetcher's error when a range was asked for and the server answered with the
/// whole file: a file read in place by range is downloaded whole instead.
pub const NO_RANGES: &str = "the server doesn't answer byte-range requests";

enum Entry {
    Ready(Arc<Payload>, usize, Option<crate::address::Origin>),
    Pending,
    Failed(String, Instant),
}

struct Slot {
    entry: Entry,
    /// A restrictive request's refusal must not poison a later explicit local request.
    ceiling: crate::address::Reach,
    /// Completed Public and Local outcomes coexist; only one fetch per URL runs at a time.
    other: Option<(crate::address::Reach, Entry)>,
    used: u64,
    /// When the map last asked for it ([`get`]): a waiting tile not asked for lately is dropped.
    asked: Instant,
    epoch: u64,
}

impl Slot {
    /// Prefer this caller's completed outcome; otherwise a narrower ready answer can be shared.
    fn for_reach(&self, ceiling: crate::address::Reach) -> (&Entry, crate::address::Reach) {
        if let Some((reach, entry)) = &self.other
            && *reach == ceiling
        {
            return (entry, *reach);
        }
        (&self.entry, self.ceiling)
    }

    /// Both resident outcomes count towards the cache's single memory budget.
    fn bytes(&self) -> usize {
        let bytes = |entry: &Entry| match entry {
            Entry::Ready(_, n, _) => *n,
            _ => 0,
        };
        bytes(&self.entry) + self.other.as_ref().map_or(0, |(_, entry)| bytes(entry))
    }
}

#[derive(Default)]
struct Cache {
    slots: HashMap<String, Slot>,
    bytes: usize,
    tick: u64,
    /// When the map last asked for any address.
    latest: Option<Instant>,
}

impl Cache {
    fn forget_archive(&mut self, archive: &str) {
        let mut dropped = 0;
        self.slots.retain(|key, slot| {
            if resource_of(key) != archive {
                return true;
            }
            dropped += slot.bytes();
            false
        });
        self.bytes = self.bytes.saturating_sub(dropped);
    }

    /// Removes pending slots whose captured epoch fell below `floor` after archive-epoch
    /// reclamation, so an unrelated in-flight read rejected by [`if_archive_current`] never
    /// leaves its slot wedged in `Entry::Pending`.
    fn forget_stale_pending(&mut self, floor: u64) {
        let mut dropped = 0;
        self.slots.retain(|_, slot| {
            if matches!(slot.entry, Entry::Pending) && slot.epoch < floor {
                dropped += slot.bytes();
                false
            } else {
                true
            }
        });
        self.bytes = self.bytes.saturating_sub(dropped);
    }
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(Mutex::default)
}

fn lock() -> std::sync::MutexGuard<'static, Cache> {
    cache().lock().unwrap_or_else(|e| e.into_inner())
}

static GENERATION: AtomicU64 = AtomicU64::new(0);
static CLEARS: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// The [`mbtiles::epoch`](crate::mbtiles::epoch) of the latest [`sign_out`] (a sign-in calls it
/// too): an answer to a read asked for before it is not kept ([`land`]).
static SIGNED_OUT: AtomicU64 = AtomicU64::new(0);

/// Maximum per-resource archive epochs kept before reclaiming the oldest half into `floor`.
pub(crate) const MAX_ARCHIVE_EPOCHS: usize = 4096;

#[derive(Default)]
struct ArchiveEpochs {
    /// Per-resource reload epoch, always keyed by [`resource_of`].
    entries: HashMap<String, u64>,
    /// Minimum epoch reported for resources not in `entries`: reclaiming raises `floor` to the
    /// highest evicted epoch so any in-flight completion captured before a reclaimed reload stays
    /// rejected by [`if_archive_current`] (#2642).
    floor: u64,
}

impl ArchiveEpochs {
    fn get(&self, url: &str) -> u64 {
        self.entries.get(resource_of(url)).copied().unwrap_or(self.floor)
    }

    /// Records `rev` for `url`, returning `Some(new_floor)` if reclamation advanced `floor`.
    fn bump(&mut self, url: &str, rev: u64) -> Option<u64> {
        self.entries.insert(resource_of(url).to_string(), rev);
        if self.entries.len() > MAX_ARCHIVE_EPOCHS {
            let before = self.floor;
            self.reclaim();
            if self.floor > before {
                return Some(self.floor);
            }
        }
        None
    }

    /// Bounds epoch memory to `MAX_ARCHIVE_EPOCHS` entries by raising `floor` past the median
    /// revision (`cutoff + 1`) and retaining only entries strictly newer than `cutoff`. Every
    /// evicted entry and untracked archive therefore observes a strictly higher effective epoch,
    /// so abandoned loads at `cutoff` can never publish over fresh reads; `Entry::Pending` cache
    /// slots and untracked PMTiles archive/leaf entries are discarded on floor advance (Ready
    /// cache slots and MBTiles infos survive). This only occurs after more than
    /// `MAX_ARCHIVE_EPOCHS` distinct reloaded resources in one session, trading rare re-reads for
    /// bounded memory.
    fn reclaim(&mut self) {
        let keep = MAX_ARCHIVE_EPOCHS / 2;
        if self.entries.len() <= keep {
            return;
        }
        let mut revs: Vec<u64> = self.entries.values().copied().collect();
        let drop_count = revs.len() - keep;
        let (_, nth, _) = revs.select_nth_unstable(drop_count - 1);
        let cutoff = *nth;
        self.floor = self.floor.max(cutoff.saturating_add(1));
        self.entries.retain(|_, rev| *rev > cutoff);
    }
}

/// Source revisions are locked before any retained cache. Publication and reload share this
/// lock. [`if_archive_current`] runs its `f` while holding it (`land`, `keep` and
/// `remember_info` run there), so such a callback must not do I/O or call back into code that
/// takes this lock; any other I/O runs after releasing it.
fn archive_epochs() -> &'static Mutex<ArchiveEpochs> {
    static E: std::sync::LazyLock<Mutex<ArchiveEpochs>> = std::sync::LazyLock::new(Mutex::default);
    &E
}

/// The most recent reload of just these archives. Reload stamps increase globally, so any
/// selected source changing increases this maximum; unrelated reloads and tile arrivals do not.
/// The caller retains the source paths and can compare again without allocating a snapshot.
pub fn archive_revision<'a>(archives: impl IntoIterator<Item = &'a str>) -> u64 {
    let mut archives = archives.into_iter();
    let Some(first) = archives.next() else { return 0 };
    let epochs = archive_epochs().lock().unwrap_or_else(|e| e.into_inner());
    std::iter::once(first).chain(archives).map(|url| epochs.get(url)).max().unwrap_or(0)
}

pub(crate) fn archive_epoch(url: &str) -> u64 {
    archive_epochs().lock().unwrap_or_else(|e| e.into_inner()).get(url)
}

pub(crate) fn if_archive_current<T>(url: &str, epoch: u64, f: impl FnOnce() -> T) -> Option<T> {
    let epochs = archive_epochs().lock().unwrap_or_else(|e| e.into_inner());
    if epochs.get(url) != epoch {
        drop(epochs);
        return None;
    }
    Some(f())
}

fn fetcher() -> &'static Mutex<Option<Arc<Fetcher>>> {
    static F: OnceLock<Mutex<Option<Arc<Fetcher>>>> = OnceLock::new();
    F.get_or_init(Mutex::default)
}

fn image_decoder() -> &'static Mutex<Option<Arc<ImageDecoder>>> {
    static D: OnceLock<Mutex<Option<Arc<ImageDecoder>>>> = OnceLock::new();
    D.get_or_init(Mutex::default)
}

fn waker() -> &'static Mutex<Option<Arc<dyn Fn() + Send + Sync>>> {
    static W: OnceLock<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = OnceLock::new();
    W.get_or_init(Mutex::default)
}

/// Replaces how addresses are fetched (the browser's `fetch`). `done` must be called once.
/// Decode download markers with [`split_download_limit`] and enforce their budget while reading.
/// The legacy byte-only hook is a trusted embedding override responsible for its own
/// destination policy. New transports should use set_fetcher_with_origin to receive the
/// inherited ceiling and report actual provenance; this hook cannot report redirects or peers.
pub fn set_fetcher(f: impl Fn(String, Done) + Send + Sync + 'static) {
    set_fetcher_omitting(move |url, done, _| f(url, done));
}

/// Like [`set_fetcher`], also handing the fetcher the statuses its caller expects (a tile past a
/// map's edge): a transport keeping diagnostics passes them to
/// [`RequestDiagnostics::omit_statuses`], so it records what the native transport records.
pub fn set_fetcher_omitting(f: impl Fn(String, Done, &'static [u16]) + Send + Sync + 'static) {
    *fetcher().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Box::new(move |url, ceiling, done, omit| {
        let clean = split_range(split_tail(split_download_limit(&url).0).0).0;
        let dest = crate::s3::bound_destination(clean).ok().flatten().unwrap_or_else(|| clean.to_string());
        let origin = crate::address::Origin::named(&dest).narrow_reach(ceiling);
        f(url, Box::new(move |r| done(r.map(|bytes| Fetched { validators: Default::default(), bytes, origin }))), omit);
    })));
}

/// Installs a trusted replacement transport. The transport must check normalized URLs,
/// redirects and (when available) actual peers against the supplied ceiling before sending.
/// This wrapper validates the reported final origin before accepting bytes; it cannot undo
/// a request already sent. Completion reports provenance atomically with the bytes.
/// Browser transports use Origin::named on a normalized
/// destination; replacement native transports can use Origin::connected with their actual
/// socket peer. The built-in native connector records its peer reach separately.
/// The reported origin also owns login provenance: use Origin::retain_binding only if every
/// hop retained the selected login. Completion never restores a binding the transport dropped.
pub fn set_fetcher_with_origin(f: impl Fn(String, crate::address::Reach, FetchedDone, &'static [u16]) + Send + Sync + 'static) {
    *fetcher().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Box::new(move |url, ceiling, done, omit| {
        f(
            url,
            ceiling,
            Box::new(move |result| {
                done(result.and_then(|fetched| {
                    crate::address::check_reach(&fetched.origin.url, ceiling)?;
                    if !fetched.origin.reach.within(ceiling) {
                        return Err("the fetched answer exceeds its request's network reach".into());
                    }
                    Ok(fetched)
                }));
            }),
            omit,
        );
    })));
}

/// Undoes [`set_fetcher`]: addresses are fetched natively again (a test done with its own).
pub fn clear_fetcher() {
    *fetcher().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Undoes [`set_poster`]: JSON POSTs use the native transport again.
pub fn clear_poster() {
    *poster().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Undoes [`set_header`]: HEAD requests use the native transport again.
pub fn clear_header() {
    *header().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

const MAX_PUBLIC_ONLY: usize = 16_384;
const MAX_PUBLIC_TEMPLATES: usize = 1024;
const MAX_NAMED_LOCAL: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
struct PublicTemplate {
    scheme: String,
    authority_parts: Vec<String>,
    tail_parts: Vec<String>,
}

impl PublicTemplate {
    fn parse(template: &str) -> Option<Self> {
        if !(template.contains('{') && template.contains('}')) {
            return None;
        }
        let (scheme, authority, tail) = split_url_parts(template)?;
        let authority_parts = split_placeholders(authority, true)?;
        let tail_parts = split_placeholders(tail, false)?;
        Some(Self { scheme, authority_parts, tail_parts })
    }

    fn matches(&self, candidate: &str) -> bool {
        let Some((scheme, authority, tail)) = split_url_parts(candidate) else { return false };
        scheme == self.scheme
            && glob_matches(&authority.to_ascii_lowercase(), &self.authority_parts)
            && glob_matches(tail, &self.tail_parts)
    }

    fn could_overlap(&self, other: &Self) -> bool {
        if self.scheme != other.scheme {
            return false;
        }
        match (self.authority_parts.as_slice(), other.authority_parts.as_slice()) {
            ([a], [b]) => a == b,
            ([a], parts) => glob_matches(a, parts),
            (parts, [b]) => glob_matches(b, parts),
            (a, b) => {
                // Both authorities contain placeholders: two globs can only match a common
                // authority if one's fixed prefix is a prefix of the other's and one's fixed
                // suffix is a suffix of the other's.
                let prefix_ok = match (a.first(), b.first()) {
                    (Some(pa), Some(pb)) => pa.starts_with(pb.as_str()) || pb.starts_with(pa.as_str()),
                    _ => true,
                };
                let suffix_ok = match (a.last(), b.last()) {
                    (Some(sa), Some(sb)) => sa.ends_with(sb.as_str()) || sb.ends_with(sa.as_str()),
                    _ => true,
                };
                prefix_ok && suffix_ok
            }
        }
    }
}

fn split_url_parts(url: &str) -> Option<(String, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let mut depth = 0usize;
    let mut sep = rest.len();
    for (at, ch) in rest.char_indices() {
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => depth = depth.saturating_sub(1),
            '/' | '?' | '#' if depth == 0 => {
                sep = at;
                break;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    let authority = &rest[..sep];
    let mut depth = 0usize;
    let mut host_at = 0usize;
    for (at, ch) in authority.char_indices() {
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => depth = depth.saturating_sub(1),
            '@' if depth == 0 => host_at = at + 1,
            _ => {}
        }
    }
    let authority = &authority[host_at..];
    if authority.is_empty() {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), authority, &rest[sep..]))
}

fn split_placeholders(s: &str, lowercase: bool) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut rest = s;
    while let Some((lit, after_open)) = rest.split_once('{') {
        let (_, after_close) = after_open.split_once('}')?;
        parts.push(if lowercase { lit.to_ascii_lowercase() } else { lit.to_string() });
        rest = after_close;
    }
    parts.push(if lowercase { rest.to_ascii_lowercase() } else { rest.to_string() });
    Some(parts)
}

fn glob_matches(candidate: &str, parts: &[String]) -> bool {
    match parts {
        [] => candidate.is_empty(),
        [only] => candidate == only,
        [first, rest @ ..] => {
            let Some(mut rem) = candidate.strip_prefix(first.as_str()) else { return false };
            let Some((last, middle)) = rest.split_last() else { return true };
            if !rem.ends_with(last.as_str()) {
                return false;
            }
            rem = &rem[..rem.len() - last.len()];
            for seg in middle {
                let Some((_, after)) = rem.split_once(seg.as_str()) else { return false };
                rem = after;
            }
            true
        }
    }
}

/// Fixed-size Bloom filter for overflowed public-only restrictions: never has false negatives
/// (a restricted URL is never silently widened back to `Local`), keeps memory bounded, and avoids
/// locking every unrelated URL into `Reach::Public` when the exact or template tables fill (#2642).
struct Bloom<const WORDS: usize> {
    bits: [u64; WORDS],
    set_bits: usize,
}

impl<const WORDS: usize> Bloom<WORDS> {
    fn new() -> Self {
        Self { bits: [0u64; WORDS], set_bits: 0 }
    }

    fn hashes_parts(parts: &[&[u8]]) -> [usize; 4] {
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
        for part in parts {
            for &b in *part {
                h1 ^= u64::from(b);
                h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
                h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(b);
            }
        }
        let mix = |mut x: u64| {
            x ^= x >> 30;
            x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x ^= x >> 27;
            x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
            x ^ (x >> 31)
        };
        let a = mix(h1);
        let b = mix(h2) | 1;
        let total = (WORDS * 64) as u64;
        [
            (a % total) as usize,
            (a.wrapping_add(b) % total) as usize,
            (a.wrapping_add(b.wrapping_mul(2)) % total) as usize,
            (a.wrapping_add(b.wrapping_mul(3)) % total) as usize,
        ]
    }

    fn insert_parts(&mut self, parts: &[&[u8]]) {
        for bit in Self::hashes_parts(parts) {
            if let Some(word) = self.bits.get_mut(bit / 64) {
                let mask = 1u64 << (bit % 64);
                if (*word & mask) == 0 {
                    *word |= mask;
                    self.set_bits += 1;
                }
            }
        }
    }

    fn contains_parts(&self, parts: &[&[u8]]) -> bool {
        Self::hashes_parts(parts).into_iter().all(|bit| self.bits.get(bit / 64).is_some_and(|w| (*w & (1u64 << (bit % 64))) != 0))
    }

    fn insert(&mut self, key: &[u8]) {
        self.insert_parts(&[key]);
    }

    fn contains(&self, key: &[u8]) -> bool {
        self.contains_parts(&[key])
    }

    /// True once more than half the filter's bits are set.
    fn is_dense(&self) -> bool {
        self.set_bits > WORDS * 32
    }
}

#[derive(Default)]
struct PublicOnly {
    seq: u64,
    exact: std::collections::HashSet<String>,
    templates: Vec<(PublicTemplate, u64)>,
    named_order: std::collections::VecDeque<String>,
    named_local: std::collections::HashSet<String>,
    /// User-named tile templates (`allow_named`) with insertion sequence so relative precedence
    /// against public templates is preserved (#2642).
    named_templates: std::collections::VecDeque<(PublicTemplate, u64)>,
    /// Overflow Bloom filter for exact URLs once `exact` reaches [`MAX_PUBLIC_ONLY`].
    overflow_exact: Option<Box<Bloom<8192>>>,
    /// Overflow Bloom filter for concrete-authority templates (`scheme\0authority`) once
    /// `templates` reaches [`MAX_PUBLIC_TEMPLATES`].
    overflow_origins: Option<Box<Bloom<4096>>>,
    /// Overflow Bloom filter for wildcard-authority template domain suffixes (`scheme\0.suffix`).
    overflow_suffixes: Option<Box<Bloom<2048>>>,
    /// Longest suffix byte length inserted into `overflow_suffixes`, bounding probes in
    /// [`Self::overflow_templates_match`] by stored suffix length rather than authority length.
    overflow_suffix_max_len: usize,
    /// Whether exact or template restrictions have spilled into an approximate overflow Bloom
    /// filter (reported once via [`take_public_only_spilled`]).
    spilled: bool,
    /// Whether [`take_public_only_spilled`] has reported the overflow spill.
    said_spilled: bool,
    /// Number of oldest user-named templates evicted when `named_templates` reached
    /// [`MAX_NAMED_LOCAL`] (reported via [`take_named_templates_dropped`]).
    named_templates_dropped: u32,
    /// Number of oldest concrete user-named local addresses evicted when `named_order` reached
    /// [`MAX_NAMED_LOCAL`] (reported via [`take_named_local_dropped`]).
    named_local_dropped: u32,
    /// Ultimate fail-closed backstop: only engaged if an overflow filter itself exceeds 50% bit
    /// density or more than [`MAX_PUBLIC_TEMPLATES`] entries that cannot safely spill into the
    /// overflow filters accumulate. Reported via [`take_public_only_full`].
    saturated: bool,
    /// Whether [`take_public_only_full`] has said that capacity was reached.
    said_full: bool,
}

impl PublicOnly {
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn flush_exact_to_overflow(&mut self) -> bool {
        if self.saturated || self.exact.is_empty() {
            return false;
        }
        let bloom = self.overflow_exact.get_or_insert_with(|| Box::new(Bloom::new()));
        for url in self.exact.drain() {
            bloom.insert(url.as_bytes());
        }
        self.spilled = true;
        if bloom.is_dense() {
            self.saturated = true;
        }
        true
    }

    fn template_in_overflow(&self, tpl: &PublicTemplate) -> bool {
        if let [only] = tpl.authority_parts.as_slice() {
            self.overflow_origins.as_deref().is_some_and(|b| b.contains_parts(&[tpl.scheme.as_bytes(), b"\0", only.as_bytes()]))
        } else if let Some(last) = tpl.authority_parts.last()
            && last.contains('.')
            && last != "."
        {
            last.len() <= self.overflow_suffix_max_len
                && self.overflow_suffixes.as_deref().is_some_and(|b| b.contains_parts(&[tpl.scheme.as_bytes(), b"\0", last.as_bytes()]))
        } else {
            false
        }
    }

    fn flush_templates_to_overflow(&mut self) -> bool {
        if self.saturated {
            return false;
        }
        let origins = &mut self.overflow_origins;
        let suffixes = &mut self.overflow_suffixes;
        let suffix_max_len = &mut self.overflow_suffix_max_len;
        let named_templates = &self.named_templates;
        let mut shed = false;
        self.templates.retain(|(tpl, seq)| {
            // Keep templates that must override an older overlapping user-named template so
            // relative precedence stays exact.
            if named_templates.iter().any(|(nt, ns)| *ns < *seq && tpl.could_overlap(nt)) {
                return true;
            }
            if let [only] = tpl.authority_parts.as_slice() {
                let bloom = origins.get_or_insert_with(|| Box::new(Bloom::new()));
                bloom.insert_parts(&[tpl.scheme.as_bytes(), b"\0", only.as_bytes()]);
                shed = true;
                false
            } else if let Some(last) = tpl.authority_parts.last()
                && last.contains('.')
                && last != "."
            {
                let bloom = suffixes.get_or_insert_with(|| Box::new(Bloom::new()));
                bloom.insert_parts(&[tpl.scheme.as_bytes(), b"\0", last.as_bytes()]);
                *suffix_max_len = (*suffix_max_len).max(last.len());
                shed = true;
                false
            } else {
                true
            }
        });
        if shed {
            self.spilled = true;
        }
        if origins.as_deref().is_some_and(Bloom::is_dense) || suffixes.as_deref().is_some_and(Bloom::is_dense) {
            self.saturated = true;
        }
        shed
    }

    fn overflow_templates_match(&self, base: &str) -> bool {
        if self.overflow_origins.is_none() && self.overflow_suffixes.is_none() {
            return false;
        }
        let Some((scheme, authority, _)) = split_url_parts(base) else { return false };
        let auth: std::borrow::Cow<'_, str> = if authority.bytes().any(|b| b.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(authority.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(authority)
        };
        let scheme = scheme.as_bytes();
        if let Some(bloom) = self.overflow_origins.as_deref()
            && bloom.contains_parts(&[scheme, b"\0", auth.as_bytes()])
        {
            return true;
        }
        if let Some(bloom) = self.overflow_suffixes.as_deref()
            && self.overflow_suffix_max_len > 0
        {
            // Probe every character boundary up to the longest stored suffix length so non-dot
            // suffixes (e.g. `-tiles.example.net` from `https://{s}-tiles.example.net/...` or
            // `0.0.1` from `http://{switch:127.,...}0.0.1/...`) never false-negative, without
            // allocating per probe or scaling past the longest stored suffix.
            for (idx, _) in auth.char_indices().rev() {
                if auth.len() - idx > self.overflow_suffix_max_len {
                    break;
                }
                if let Some(suffix) = auth.get(idx..)
                    && bloom.contains_parts(&[scheme, b"\0", suffix.as_bytes()])
                {
                    return true;
                }
            }
        }
        false
    }
}

fn public_only() -> &'static Mutex<PublicOnly> {
    static PUBLIC: OnceLock<Mutex<PublicOnly>> = OnceLock::new();
    PUBLIC.get_or_init(Mutex::default)
}

fn canonical_resource(url: &str) -> &str {
    let url = crate::logins::inner(crate::s3::split_anonymous(resource_of(url)).0);
    let url = crate::warp::direct(url).unwrap_or(url);
    let pmtiles = url.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pmtiles"));
    if pmtiles || crate::mbtiles::check(url).is_ok() { url } else { crate::cog::split(url).0 }
}

/// Marks `url` as document-derived so range reads, headers, tiles and downloads of it connect
/// only to public internet addresses, and forgets any earlier local read of it.
pub fn restrict_to_public(url: &str) {
    restrict_all_to_public([url]);
}

/// [`restrict_to_public`] for every address of `urls` (a received file's): each is recorded,
/// then their earlier reads are forgotten ([`forget_resources`]), the cached answers gone through
/// once for all of them rather than once for each.
pub fn restrict_all_to_public<'a>(urls: impl IntoIterator<Item = &'a str>) {
    let mut bases = std::collections::HashSet::new();
    let mut spellings = std::collections::HashSet::new();
    for url in urls {
        let base = canonical_resource(url);
        if base.is_empty() || !record_public(base) {
            continue;
        }
        bases.insert(base.to_string());
        spellings.insert(forgotten_as(base).to_string());
        spellings.insert(forgotten_as(url).to_string());
    }
    if bases.is_empty() {
        return;
    }
    // Every spelling cached of the same resource: the plain one, the anonymous one and the
    // login-wrapped ones alike ([`forget`] compares the spelling it was given).
    let aliases: Vec<String> = lock()
        .slots
        .keys()
        .filter(|key| bases.contains(canonical_resource(key)))
        .map(|key| forgotten_as(resource_of(key)).to_string())
        .collect();
    spellings.extend(aliases);
    forget_resources(&spellings, &bases);
}

/// Records `base` (a canonical resource) as held to public internet addresses. Whether that
/// changed what is held, so its earlier reads must be forgotten.
fn record_public(base: &str) -> bool {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    let removed_named = p.named_local.remove(base);
    if removed_named {
        p.named_order.retain(|item| item != base);
    }
    let mut changed = removed_named;
    if let Some(tpl) = PublicTemplate::parse(base) {
        let before = p.named_templates.len();
        p.named_templates.retain(|(existing, _)| existing != &tpl);
        changed |= p.named_templates.len() != before;
        let max_overlapping_named = p.named_templates.iter().filter(|(nt, _)| tpl.could_overlap(nt)).map(|(_, s)| *s).max();
        if let Some(pos) = p.templates.iter().position(|(existing, _)| existing == &tpl) {
            if let Some(ns) = max_overlapping_named
                && p.templates.get(pos).is_some_and(|(_, existing_seq)| *existing_seq <= ns)
            {
                let next = p.next_seq();
                if let Some((_, existing_seq)) = p.templates.get_mut(pos) {
                    *existing_seq = next;
                    changed = true;
                }
            }
        } else if max_overlapping_named.is_none() && p.template_in_overflow(&tpl) {
            // Already represented in the template overflow Bloom filter; avoid re-flushing.
        } else {
            if p.templates.len() >= MAX_PUBLIC_TEMPLATES {
                let _ = p.flush_templates_to_overflow();
            }
            if p.templates.len() < MAX_PUBLIC_TEMPLATES {
                let seq = p.next_seq();
                p.templates.push((tpl, seq));
                changed = true;
            } else if !p.saturated {
                p.saturated = true;
                changed = true;
            }
        }
    }
    let already_overflow = p.overflow_exact.as_deref().is_some_and(|b| b.contains(base.as_bytes()));
    if !p.exact.contains(base) && !already_overflow {
        if p.exact.len() >= MAX_PUBLIC_ONLY {
            let _ = p.flush_exact_to_overflow();
        }
        if p.exact.len() < MAX_PUBLIC_ONLY {
            p.exact.insert(base.to_string());
            changed = true;
        } else if !p.saturated {
            p.saturated = true;
            changed = true;
        }
    }
    changed
}

/// The origin a direct warp address's base is asked under. The restriction recorded for the warp
/// address must hold for its base, which has no fragment to find it by: without it the base could
/// be read from the local network for a document that may reach only the public one.
fn direct_base_origin(url: &str, from: Option<&crate::address::Origin>) -> Option<crate::address::Origin> {
    if ceiling_for(url) != crate::address::Reach::Public {
        return from.cloned();
    }
    let origin = from.map_or_else(|| url.to_string(), |o| o.url.clone());
    Some(crate::address::Origin { url: origin, reach: crate::address::Reach::Public })
}

/// Clears any document-origin restriction on `url` when the user explicitly names it directly.
pub fn allow_named(url: &str) {
    let base = canonical_resource(url);
    if base.is_empty() {
        return;
    }
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    p.exact.remove(base);
    if let Some(tpl) = PublicTemplate::parse(base) {
        p.templates.retain(|(existing, _)| existing != &tpl);
        p.named_templates.retain(|(existing, _)| existing != &tpl);
        if p.named_templates.len() >= MAX_NAMED_LOCAL {
            p.named_templates.pop_front();
            p.named_templates_dropped = p.named_templates_dropped.saturating_add(1);
        }
        let seq = p.next_seq();
        p.named_templates.push_back((tpl, seq));
    }
    if p.named_local.insert(base.to_string()) {
        if p.named_order.len() >= MAX_NAMED_LOCAL
            && let Some(oldest) = p.named_order.pop_front()
        {
            p.named_local.remove(&oldest);
            // Template allowances are tracked and counted separately in `named_templates`.
            if PublicTemplate::parse(&oldest).is_none() {
                p.named_local_dropped = p.named_local_dropped.saturating_add(1);
            }
        }
        p.named_order.push_back(base.to_string());
    }
}

/// Runs `f` with every address asked for in it read only from the internet when `held` (a
/// plugin's command: plugins reach only the internet), whatever is recorded of the address, so
/// the requests a command derives from the address it was given (a listing, a search, a next
/// page) are held as that address is. The hold is part of the request context
/// ([`rustgis_data::source::remote::held_still`]): the workers that carry the context on, as they
/// carry cancellation, are held too. Requests made later outside it follow what is recorded
/// ([`restrict_to_public`]).
pub fn held_to_public<T>(held: bool, f: impl FnOnce() -> T) -> T {
    if !held {
        return f();
    }
    let still = rustgis_data::source::remote::held_still(Arc::new(|| true));
    with_optional_still(Some(still), f)
}

/// The longest one read of a data cube summary in the browser may take, from when it is sent to
/// the last byte of its answer (#3883). Summaries take one turn in the browser, so a read that
/// comes in slowly but steadily, which the stall guard never gives up, would otherwise hold every
/// other summary back until its size cap (a search document's [`MAX_DOWNLOAD`], 256 MB: over an
/// hour at 64 KB/s). Five minutes is ample for what a summary reads: a window is at most a few
/// megabytes, and a search page a few, where 256 MB would need about 0.9 MB/s throughout.
pub const SUMMARY_READ_LIMIT: Duration = Duration::from_secs(5 * 60);

/// Runs `f` with every request made in it held to [`SUMMARY_READ_LIMIT`], where the fetcher keeps
/// a limit (the browser's): the limit is part of the request context
/// ([`rustgis_data::source::remote::time_limited_still`]), so the reads asked for from answers
/// that carry the context on are held too.
pub fn with_summary_read_limit<T>(f: impl FnOnce() -> T) -> T {
    let still = rustgis_data::source::remote::time_limited_still(Arc::new(|| true));
    with_optional_still(Some(still), f)
}

/// The overall time limit a request made in `still` is held to ([`with_summary_read_limit`]).
pub fn read_time_limit(still: &Option<Still>) -> Option<Duration> {
    rustgis_data::source::remote::is_time_limited(still).then_some(SUMMARY_READ_LIMIT)
}

/// Why a read past its overall time `limit` ([`read_time_limit`]) failed, saying the limit: the
/// fetcher names the file in front ([`rustgis_data::diagnostics::message_with_address`]) and
/// records what it answers ([`note_past_read_limit`]).
pub fn past_read_limit(limit: Duration) -> String {
    let secs = limit.as_secs();
    let limit = if secs >= 60 && secs.is_multiple_of(60) { format!("{} minutes", secs / 60) } else { format!("{secs} seconds") };
    format!(
        "not read in full within {limit}, the most one read of a data cube summary may take in the browser; the server answers too slowly from here: try again later, or use the desktop app"
    )
}

/// Runs `f` with every request made in it never signed with the session's implicit S3
/// connections when `unsigned` (a command run in a scope that may not use reserved authority: an
/// Assistant or agent without it, a plugin, an imported item). The mark is part of the request
/// context, so the workers and browser callbacks that carry the context on carry it too, and it
/// stays on a context this one is combined with: a `without_implicit_signing(false, ..)` nested in a
/// `true` one is still unsigned, as is a command that may sign nested in one that may not.
pub fn without_implicit_signing<T>(unsigned: bool, f: impl FnOnce() -> T) -> T {
    if !unsigned {
        return f();
    }
    let still = rustgis_data::source::remote::unsigned_still(Arc::new(|| true));
    with_optional_still(Some(still), f)
}

/// The network reach ceiling recorded for `url`: [`crate::address::Reach::Public`] when a web
/// document named it, or while this thread's requests are [`held_to_public`],
/// [`crate::address::Reach::Local`] otherwise.
pub fn ceiling_for(url: &str) -> crate::address::Reach {
    if rustgis_data::source::remote::requests_held() {
        return crate::address::Reach::Public;
    }
    let base = canonical_resource(url);
    if base.is_empty() {
        return crate::address::Reach::Local;
    }
    let p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    if p.exact.contains(base) {
        crate::address::Reach::Public
    } else if p.named_local.contains(base) {
        crate::address::Reach::Local
    } else if p.saturated || p.overflow_exact.as_deref().is_some_and(|b| b.contains(base.as_bytes())) {
        crate::address::Reach::Public
    } else {
        let pub_seq = p.templates.iter().filter(|(tpl, _)| tpl.matches(base)).map(|(_, s)| *s).max();
        let named_seq = p.named_templates.iter().filter(|(tpl, _)| tpl.matches(base)).map(|(_, s)| *s).max();
        match (pub_seq, named_seq) {
            (Some(ps), Some(ns)) => {
                if ps > ns {
                    crate::address::Reach::Public
                } else {
                    crate::address::Reach::Local
                }
            }
            (Some(_), None) => crate::address::Reach::Public,
            (None, Some(_)) => crate::address::Reach::Local,
            (None, None) => {
                if p.overflow_templates_match(base) {
                    crate::address::Reach::Public
                } else {
                    crate::address::Reach::Local
                }
            }
        }
    }
}

/// Whether exact or template public-only restrictions have spilled into an approximate overflow
/// Bloom filter and this hasn't been reported yet. True once, for the session to warn that an
/// unrelated local address could rarely match a false positive until restart.
pub fn take_public_only_spilled() -> bool {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    let new = p.spilled && !p.said_spilled;
    p.said_spilled |= p.spilled;
    new
}

/// Number of oldest user-named local tile templates evicted after [`MAX_NAMED_LOCAL`] was reached,
/// resetting the pending count for the session to report.
pub fn take_named_templates_dropped() -> u32 {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut p.named_templates_dropped)
}

/// Number of oldest concrete user-named local addresses evicted after [`MAX_NAMED_LOCAL`] was
/// reached, resetting the pending count for the session to report.
pub fn take_named_local_dropped() -> u32 {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut p.named_local_dropped)
}

/// Whether the addresses recorded as reaching only the internet ([`restrict_to_public`]) have
/// filled their table ([`MAX_PUBLIC_ONLY`] addresses or [`MAX_PUBLIC_TEMPLATES`] templates) and
/// this hasn't said so yet: from then on every address not recorded is read only from the
/// internet, until the restrictions are reset. True once, for the session to say.
pub fn take_public_only_full() -> bool {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    let new = p.saturated && !p.said_full;
    p.said_full |= p.saturated;
    new
}

/// Resets document-origin public restrictions recorded by [`restrict_to_public`] and [`allow_named`].
pub fn clear_public_restrictions() {
    let mut p = public_only().lock().unwrap_or_else(|e| e.into_inner());
    *p = PublicOnly::default();
}

/// Tests that fetch through the cache take turns. It has one fetcher for the whole process, so a
/// test that replaces it ([`set_fetcher`]) would answer another's fetches. It also starts fetches
/// on whichever thread is starting them already, so one test's fetch may run on another's thread,
/// later. Tests that end a login take turns too, as that empties the cache ([`clear`]), and so do
/// tests that wait for or plant what the cache holds (an archive read, a style resolved), which
/// that would drop. Tests that inspect clean failure text also take turns: a concurrent login
/// can redact even a single letter from that text. The turn puts the native fetcher back when it ends.
#[cfg(test)]
pub(crate) fn turn() -> Turn {
    static TURN: Mutex<()> = Mutex::new(());
    Turn { _held: TURN.lock().unwrap_or_else(|e| e.into_inner()) }
}

/// A test's turn at the cache ([`turn`]).
#[cfg(test)]
pub(crate) struct Turn {
    _held: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl Drop for Turn {
    fn drop(&mut self) {
        clear_fetcher();
        clear_poster();
        clear_header();
        clear_public_restrictions();
    }
}

/// Replaces how tile pictures (PNG, JPEG, WebP) are decoded: the browser's own decoder works
/// off the page's thread, where decoding them here held up every frame tiles arrived in. `done`
/// must be called once, with the picture as [`RAW`] pixels, or with the bytes given back.
pub fn set_image_decoder(f: impl Fn(Vec<u8>, Decoded) + Send + Sync + 'static) {
    *image_decoder().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Box::new(f)));
}

/// Whether `bytes` are a PNG, JPEG or WebP picture of at most 4096 pixels a side, by its header:
/// a larger one is left to [`decode_image`], whose limits refuse it before it takes the memory.
fn encoded_picture(bytes: &[u8]) -> bool {
    let known = bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xff, 0xd8, 0xff])
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"));
    // Reading the header can allocate (a PNG's colour profile is inflated with it): no more
    // than decoding the picture here may.
    known
        && image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()
            .and_then(|mut r| {
                r.limits(picture_limits());
                r.into_dimensions().ok()
            })
            .is_some_and(|(w, h)| (1..=4096).contains(&w) && (1..=4096).contains(&h))
}

/// Sets what is called whenever a fetch finishes (the app asks for a repaint).
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    *waker().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

/// When the map is next to draw again by itself (a failed read may be tried again then): each
/// wait asked for ([`notify_at`]), in milliseconds after [`alarm_base`] plus one, the earliest
/// first. Every wait is kept (the earliest [`MAX_ALARMS`]), not the earliest alone: the draw when
/// it is over may not ask again for a later one (a style kept whole while its elevation source
/// waits).
fn alarms() -> &'static Mutex<BTreeSet<u64>> {
    static A: OnceLock<Mutex<BTreeSet<u64>>> = OnceLock::new();
    A.get_or_init(Mutex::default)
}

/// The most waits kept at once: a later one past them all is left to its read, which asks again
/// on each draw while it waits.
const MAX_ALARMS: usize = 1024;

fn alarm_base() -> Instant {
    static B: OnceLock<Instant> = OnceLock::new();
    *B.get_or_init(Instant::now)
}

/// `when` as the alarms keep it.
fn alarm_at(when: Instant) -> u64 {
    (when.saturating_duration_since(alarm_base()).as_millis() as u64).saturating_add(1)
}

fn alarm_hook() -> &'static Mutex<Option<Arc<dyn Fn(Duration) + Send + Sync>>> {
    static A: OnceLock<Mutex<Option<Arc<dyn Fn(Duration) + Send + Sync>>>> = OnceLock::new();
    A.get_or_init(Mutex::default)
}

/// Sets how the app is asked to draw again after a while (a repaint after it): a read that failed
/// is tried again once its wait is over, though nothing else draws the map. The request lasts
/// one frame (egui's `request_repaint_after`): it is made again on each draw while the wait
/// lasts (see [`generation`]).
pub fn set_alarm(f: impl Fn(Duration) + Send + Sync + 'static) {
    *alarm_hook().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
}

/// Asks the app to draw again after `after` (see [`set_alarm`]).
fn ring(after: Duration) {
    let hook = alarm_hook().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(hook) = hook {
        hook(after);
    }
}

/// Draws the map again at `when`: [`generation`] goes up then, so a map waiting on a failed read
/// asks for it again. The app is asked for the earliest wait pending; each draw asks it again
/// for the earliest left (see [`generation`]).
pub fn notify_at(when: Instant) {
    let at = alarm_at(when);
    let earliest = {
        let mut a = alarms().lock().unwrap_or_else(|e| e.into_inner());
        if a.len() >= MAX_ALARMS {
            // Full: a wait past every one kept is left to its read; an earlier one takes the
            // latest's place.
            if a.last().is_some_and(|last| at >= *last) {
                return;
            }
            a.pop_last();
        }
        a.insert(at);
        a.first() == Some(&at)
    };
    if earliest {
        ring(when.saturating_duration_since(Instant::now()));
    }
}

/// Goes up each time a fetch finishes, and once a wait asked for ([`notify_at`]) is over: a map
/// drawn at an older generation may now draw more. Read as the map draws, it asks the app to draw
/// again at the earliest wait still pending: the app's request lasts one frame (egui's
/// `request_repaint_after`), and a draw before the wait was over (the pointer moved) used it up.
pub fn generation() -> u64 {
    let now = alarm_at(Instant::now());
    let next = {
        let mut a = alarms().lock().unwrap_or_else(|e| e.into_inner());
        let (over, next) = take_due(&mut a, now);
        if over {
            // Every wait over is one draw: the generation goes up once for them all.
            GENERATION.fetch_add(1, Ordering::Relaxed);
        }
        next
    };
    if let Some(at) = next {
        ring(Duration::from_millis(at.saturating_sub(now)));
    }
    GENERATION.load(Ordering::Relaxed)
}

/// How many times [`clear`] has run. What was read through the downloads before it and is kept
/// elsewhere (the identify pop-up's pictures) goes too: it may have been read with a login that
/// has since ended.
pub fn clears() -> u64 {
    CLEARS.load(Ordering::Relaxed)
}

/// Consumes every elapsed deadline together and returns the next one to rearm. Keeping the
/// clock as an input lets the ordering contract be tested without scheduler deadlines.
fn take_due(alarms: &mut std::collections::BTreeSet<u64>, now: u64) -> (bool, Option<u64>) {
    let over = alarms.first().is_some_and(|at| *at <= now);
    if over {
        *alarms = alarms.split_off(&now.saturating_add(1));
    }
    (over, alarms.first().copied())
}

/// How long until the earliest wait pending; none when there is none.
#[cfg(test)]
pub(crate) fn next_alarm() -> Option<Duration> {
    let at = alarms().lock().unwrap_or_else(|e| e.into_inner()).first().copied()?;
    Some(Duration::from_millis(at.saturating_sub(alarm_at(Instant::now()))))
}

/// Forgets every wait pending.
#[cfg(test)]
pub(crate) fn clear_alarms() {
    alarms().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Undoes [`set_alarm`]: a test done with its own.
#[cfg(test)]
pub(crate) fn clear_alarm() {
    *alarm_hook().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A test's turn at the process-wide alarms, held by the tests that arm, read or clear them, or
/// set what rings: they run in parallel threads of one process, and one's clearing would erase
/// another's.
#[cfg(test)]
pub(crate) fn alarm_turn() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long a server that refused with 429 or 503 asked to be left before it is asked again, as
/// the error's text says it (`http status: 503 (retry after 30 s)`; see
/// [`crate::failure::with_retry_after`]).
pub fn retry_after(error: &str) -> Option<Duration> {
    let (_, rest) = error.rsplit_once("(retry after ")?;
    let secs: u64 = rest.strip_suffix(" s)")?.parse().ok()?;
    // Bounded as when written: a text from elsewhere (an address echoed) can't ask for years.
    Some(Duration::from_secs(secs.clamp(1, crate::failure::MAX_RETRY_AFTER)))
}

/// Whether a read failed because its connection dropped before its bytes were in, each time it was
/// tried (see [`crate::failure::with_drops`]): the server is there, unlike one that can't be reached.
pub(crate) fn connection_dropped(error: &str) -> bool {
    error
        .rsplit_once(" (the connection dropped, tries: ")
        .is_some_and(|(_, rest)| rest.strip_suffix(')').is_some_and(|n| n.parse::<usize>().is_ok()))
}

/// How long a failed read waits before it is tried again: what its server asked for (see
/// [`retry_after`]), else `default`.
pub fn retry_wait(error: &str, default: Duration) -> Duration {
    retry_after(error).unwrap_or(default)
}

/// How long a read that has failed `failures` times in a row waits before the next try: `wait`,
/// doubled for each failure past the first, within the hour (see [`retry_after`]'s bound), so a
/// file that never reads isn't asked for every minute all session.
pub fn backoff(wait: Duration, failures: u32) -> Duration {
    let most = Duration::from_secs(crate::failure::MAX_RETRY_AFTER);
    // Past twelve doublings the wait is over the hour whatever it was (it is a second at least).
    let doublings = failures.saturating_sub(1).min(12);
    wait.saturating_mul(1u32 << doublings).min(most)
}

/// How many fetches are under way. Once a fetch no longer counts, its [`generation`] shows.
pub fn in_flight() -> usize {
    IN_FLIGHT.load(Ordering::Acquire)
}

/// What the cache holds for `url`, fetching it when it holds nothing (or a failure old enough
/// to try again). Every failed fetch is recorded in the asking session's diagnostics: use
/// [`get_tile`] for a map tile, whose 404 is routine.
pub fn get(url: &str, want: Want) -> State {
    request(url, want, &[], None).0
}

/// Like [`get`], for a map tile: a server's 404 (no tile there) or 410 (no longer there) for it
/// is routine (the map asks past an area's edges, and the map draws both as a gap: see
/// [`crate::warp::missing`]), so it isn't recorded as a failure; each would flood the history
/// and evict real failures. The omission is noted once per server instead. A picture that isn't
/// a tile (a single-image layer, a layout's picture, a style's sprite sheet) goes through
/// [`get`], so its 404 is recorded.
pub fn get_tile(url: &str, want: Want) -> State {
    get_tile_from(url, want, None)
}

/// Requests a tile under its supplying document's reach, with routine missing-tile statuses.
pub(crate) fn get_tile_from(url: &str, want: Want, from: Option<&crate::address::Origin>) -> State {
    request(url, want, TILE_OMIT, from).0
}

/// Requests a document-selected asset without granting it an explicit local allowance.
pub(crate) fn get_from(url: &str, want: Want, from: Option<&crate::address::Origin>) -> State {
    request(url, want, &[], from).0
}

/// Returns JSON and its effective origin from the same cache entry and lock acquisition.
pub(crate) fn document(url: &str, from: Option<&crate::address::Origin>) -> (State, Option<crate::address::Origin>) {
    let (state, origin, _) = request(url, Want::Json, &[], from);
    (state, origin)
}

/// A drawable tile and any omissions in a usable partial composite, from the same lookup.
pub(crate) fn tile_noted(url: &str, want: Want, from: Option<&crate::address::Origin>) -> (State, Option<String>) {
    let (state, _, note) = request(url, want, TILE_OMIT, from);
    (state, note)
}

/// Missing tiles and a view's unfetched dropped work are ordinary gaps, not drawing errors.
pub(crate) fn routine_tile_failure(error: &str) -> bool {
    error == DROPPED || http_status(error).is_some_and(|status| TILE_OMIT.contains(&status))
}

/// The statuses a map tile's request omits ([`get_tile`]).
const TILE_OMIT: &[u16] = &[404, 410];

/// [`get`] with the statuses that are expected answers for this fetch.
fn request(
    url: &str,
    want: Want,
    omit: &'static [u16],
    from: Option<&crate::address::Origin>,
) -> (State, Option<crate::address::Origin>, Option<String>) {
    if let Err(e) = crate::logins::check(resource_of(url)) {
        return (State::Failed(e.to_string()), None, None);
    }
    // A map tile of a layer in another system: its service's picture as it comes, or made from
    // its pictures (#769).
    if let Some(base) = crate::warp::direct(url) {
        let base_from = direct_base_origin(url, from);
        return request(base, want, omit, base_from.as_ref());
    }
    // This shared entry point also serves documents, sprites and archive readers without
    // drawing. Drawing checks separately so it can report refusals in unfetched margin tiles.
    if let Some(from) = from
        && let Err(e) = from.check(url)
    {
        return refused_request(url, e);
    }
    let ceiling = from.map_or(crate::address::Reach::Local, |o| o.reach).narrow(ceiling_for(url));
    if ceiling == crate::address::Reach::Public
        && is_web_target(resource_of(url))
        && let Err(e) = crate::address::check_reach(resource_of(url), crate::address::Reach::Public)
    {
        return refused_request(url, e);
    }
    let epochs = archive_epochs().lock().unwrap_or_else(|e| e.into_inner());
    let epoch = epochs.get(url);
    let now = Instant::now();
    let mut c = lock();
    c.tick += 1;
    let tick = c.tick;
    c.latest = Some(now);
    if let Some(slot) = c.slots.get_mut(url) {
        slot.used = tick;
        slot.asked = now;
        let (entry, stored_ceiling) = slot.for_reach(ceiling);
        match entry {
            Entry::Ready(p, _, origin) => {
                if origin.as_ref().map_or(stored_ceiling.within(ceiling), |o| o.reach.within(ceiling)) {
                    return (State::Ready(p.clone()), origin.clone(), None);
                }
                // The same name can resolve both locally and publicly. Retry through the
                // restrictive pool rather than reusing local bytes or hiding the public answer.
            }
            Entry::Pending => return (State::Pending, None, None),
            Entry::Failed(e, at) if ceiling == stored_ceiling && at.elapsed() < retry_wait(e, RETRY) => {
                // A server that said when to come back (429 or 503 with `Retry-After`) is asked
                // again then: the map draws again at that time, though nothing else draws it.
                // One that didn't is asked again by the next draw after a minute, as before.
                if let Some(wait) = retry_after(e) {
                    notify_at(*at + wait);
                }
                return (State::Failed(e.clone()), None, None);
            }
            Entry::Failed(..) => {}
        }
        // Another reach is fetching this URL. Its completion leaves this caller's retained
        // outcome intact; wait before retrying an expired or absent outcome of our own.
        if matches!(slot.entry, Entry::Pending) {
            return (State::Pending, None, None);
        }
    }
    if crate::warp::is_warp(url) {
        drop(c);
        drop(epochs);
        // Made once its pictures are here; asked again (as the map draws) until then. Its pictures
        // are fetched at the reach this tile is asked for: a composite restricted to public
        // addresses must not fetch its components from the local network, whoever asked.
        let pictures_from = match from {
            _ if ceiling != crate::address::Reach::Public => from.cloned(),
            Some(o) => Some(crate::address::Origin { url: o.url.clone(), reach: crate::address::Reach::Public }),
            None => Some(crate::address::Origin { url: url.into(), reach: crate::address::Reach::Public }),
        };
        let mut note = None;
        return (
            match crate::warp::make(url, pictures_from.as_ref()) {
                crate::warp::Made::Waiting => State::Pending,
                crate::warp::Made::Done(payload) => {
                    let payload = Arc::new(payload);
                    let n = payload_bytes(&payload);
                    store_from(
                        url,
                        Entry::Ready(payload.clone(), n, Some(crate::address::Origin { url: url.into(), reach: ceiling })),
                        ceiling,
                    );
                    State::Ready(payload)
                }
                crate::warp::Made::ForNow(payload, omitted) => {
                    note = Some(omitted);
                    State::Ready(payload)
                }
                crate::warp::Made::Failed(e) => {
                    store_from(url, Entry::Failed(e.clone(), Instant::now()), ceiling);
                    State::Failed(e)
                }
            },
            None,
            note,
        );
    }
    let asked_at = crate::mbtiles::epoch();
    keep_for(&mut c, url, Entry::Pending, ceiling);
    if let Some(slot) = c.slots.get_mut(url) {
        slot.epoch = epoch;
    }
    drop(c);
    drop(epochs);
    start(url.to_string(), want, omit, epoch, asked_at, ceiling);
    (State::Pending, None, None)
}

/// A cache-policy refusal is a failed request too: record it like a transport refusal,
/// after releasing the cache lock, so it cannot become unexplained missing tiles.
fn refused_request(url: &str, message: String) -> (State, Option<crate::address::Origin>, Option<String>) {
    note_refusal(url, &message);
    (State::Failed(message), None, None)
}

/// A policy refusal is retried by drawing each frame; keep its network facts once per history.
pub(crate) fn note_refusal(url: &str, message: &str) {
    // Validation reports the effective web destination, without request-only account markers.
    // Resolve S3 endpoints without credentials, signing or I/O, just as destination checks do.
    let plain = crate::logins::inner(crate::s3::split_anonymous(url).0);
    let destination = match crate::s3::bound_destination(plain) {
        Ok(Some(at)) => Some(at),
        _ if crate::s3::is_s3(plain) => crate::s3::https_url(url).ok(),
        _ => None,
    };
    let effective = destination.as_deref().unwrap_or(plain);
    let mut diagnostics = RequestDiagnostics::new(effective, "GET");
    diagnostics.once = true;
    // Keep the reason independent of expanded tile paths; the history groups by server.
    let reason =
        message.strip_prefix(url).or_else(|| message.strip_prefix(effective)).and_then(|s| s.strip_prefix(": ")).unwrap_or(message);
    diagnostics.failed(&Failure::new(effective, reason));
}

/// What the cache holds for `url`, without fetching it.
pub fn peek(url: &str) -> Option<Arc<Payload>> {
    peek_from(url, None)
}

/// A cache-only lookup cannot reuse a local answer for a public document.
pub(crate) fn peek_from(url: &str, from: Option<&crate::address::Origin>) -> Option<Arc<Payload>> {
    crate::logins::check(resource_of(url)).ok()?;
    if let Some(base) = crate::warp::direct(url) {
        let base_from = direct_base_origin(url, from);
        return peek_from(base, base_from.as_ref());
    }
    let mut c = lock();
    c.tick += 1;
    let tick = c.tick;
    let slot = c.slots.get_mut(url)?;
    let ceiling = from.map_or(crate::address::Reach::Local, |o| o.reach).narrow(ceiling_for(url));
    let (entry, stored_ceiling) = slot.for_reach(ceiling);
    match entry {
        Entry::Ready(p, _, origin) => {
            if !origin.as_ref().map_or(stored_ceiling.within(ceiling), |o| o.reach.within(ceiling))
                || from.is_some_and(|f| f.check(url).is_err())
            {
                return None;
            }
            let payload = p.clone();
            slot.used = tick;
            Some(payload)
        }
        _ => None,
    }
}

/// Why the fetch of `url` failed, when the cache holds a failure for it, without asking for it
/// again: what a drawing asked for and couldn't have, for a caller that must say so (an export
/// of a tile layer).
pub fn peek_failure(url: &str) -> Option<String> {
    if let Err(e) = crate::logins::check(resource_of(url)) {
        return Some(e.to_string());
    }
    if let Some(base) = crate::warp::direct(url) {
        return peek_failure(base);
    }
    let c = lock();
    match &c.slots.get(url)?.entry {
        Entry::Failed(e, _) => Some(e.clone()),
        _ => None,
    }
}

/// Forgets everything (and failures, so they are tried again).
pub fn clear() {
    let mut c = lock();
    c.slots.retain(|_, s| {
        s.other = None;
        matches!(s.entry, Entry::Pending)
    });
    c.bytes = 0;
    drop(c);
    // Styles, TileJSON documents and PMTiles archives are read again too.
    crate::source::forget();
    crate::picture::forget();
    crate::draw::forget_boxes();
    crate::sprite::forget();
    crate::pmtiles::forget();
    crate::mbtiles::forget();
    crate::cog::forget();
    crate::warp::forget();
    crate::status::clear();
    rustgis_data::source::remote::forget();
    CLEARS.fetch_add(1, Ordering::Relaxed);
    // The map draws again (and the pop-up's pictures are forgotten): the waker wakes an idle app,
    // as when a fetch ends, so a clear from a worker thread isn't left until the next input.
    notify();
}

/// Forgets everything, as [`clear`], when a login the downloads use without a binding of their
/// own (Earthdata, ArcGIS, Copernicus, Earth Engine, S3) or an S3 endpoint ends, or a sign-in may replace it. A read
/// under way that answers after this is not kept either, as [`login_gone`] does for a service
/// login.
pub fn sign_out() {
    // Before the clear: an answer that lands between the two is dropped, one before goes with it.
    SIGNED_OUT.fetch_max(crate::mbtiles::next_epoch(), Ordering::SeqCst);
    clear();
}

/// A sign-out recorded and its clear not yet run: what a read landing between the two sees.
#[cfg(test)]
pub(crate) fn record_sign_out() {
    SIGNED_OUT.fetch_max(crate::mbtiles::next_epoch(), Ordering::SeqCst);
}

/// Whether a read asked for at `asked_at` (an [`mbtiles::epoch`](crate::mbtiles::epoch)) began
/// before the latest [`sign_out`].
pub(crate) fn signed_out_since(asked_at: u64) -> bool {
    asked_at < SIGNED_OUT.load(Ordering::SeqCst)
}

/// The resource a cache key reads: its address without a download budget, a byte range or a
/// tail, and for a tile of a PMTiles, COG or MBTiles archive (or a GeoTIFF member of a zip),
/// the archive's address.
fn resource_of(key: &str) -> &str {
    let key = split_download_limit(key).0;
    let key = split_tail(key).0;
    let key = split_range(key).0;
    // Archive file names are whole: only COG keys carry a look after `#`.
    if crate::mbtiles::is_tile(key) || key.starts_with(crate::pmtiles::SCHEME) {
        return key.split_once('@').map_or(key, |(_, archive)| archive);
    }
    let key = if key.starts_with(crate::cog::SCHEME) {
        key.split_once('@').map_or(key, |(_, archive)| crate::cog::split(archive).0)
    } else {
        key
    };
    key.split_once(crate::cog::MEMBER).map_or(key, |(archive, _)| archive)
}

/// Forgets what was read of one address (and of the archive or file it names), so it is read
/// again, as [`clear`] does for everything: after the login that signs it changed (a source
/// whose address stays the same, read again with other keys). Reads under way are kept, except an
/// MBTiles file's tiles: it is forgotten when it may be replaced, and its old tiles mustn't stay.
pub fn forget(url: &str) {
    forget_resources(&std::collections::HashSet::from([forgotten_as(url).to_string()]), &std::collections::HashSet::new());
}

/// The resource [`forget`] forgets for `url`: without a download limit, and without a COG's look.
fn forgotten_as(url: &str) -> &str {
    let url = split_download_limit(url).0;
    // PMTiles and MBTiles paths are taken whole (see `resource_of`), even with a look-like name.
    let pmtiles = url.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pmtiles"));
    if pmtiles || crate::mbtiles::check(url).is_ok() { url } else { crate::cog::split(url).0 }
}

/// Forgets what was read of every address made from one of `templates`
/// (`…/{z}/{x}/{y}.png`, `…&BBOX={bbox-epsg-3857}`), as [`forget`] does for one address, and the
/// pictures drawn from tiles. Other addresses keep what was read of them, as does one a server
/// said to wait for (`Retry-After`), until that time: a whole file, when it is one of its pieces.
pub fn forget_matching(templates: &[&str]) {
    // Templates and cached addresses are compared as one resource, without a login's wrapper, a
    // COG's look or a warped layer's layout.
    fn base(url: &str) -> &str {
        let url = canonical_resource(url);
        url.split_once(rustgis_data::ogc::warp::MARK).map_or(url, |(base, _)| base)
    }
    let templates: Vec<String> = templates.iter().flat_map(|t| switched(base(t))).collect();
    let made = |key: &str| templates.iter().any(|t| made_from(t, base(key)));
    let waiting = |entry: &Entry| matches!(entry, Entry::Failed(e, at) if retry_after(e).is_some_and(|wait| at.elapsed() < wait));
    let c = lock();
    // A file read in pieces (a COG, a PMTiles archive) is one address to its server: while any
    // of it waits, none of it is read again.
    let busy: std::collections::HashSet<&str> = c
        .slots
        .iter()
        .filter(|(_, slot)| waiting(&slot.entry) || slot.other.as_ref().is_some_and(|(_, e)| waiting(e)))
        .map(|(k, _)| resource_of(k))
        .collect();
    let resources = c.slots.keys().filter(|k| made(k) && !busy.contains(resource_of(k))).map(|k| resource_of(k).to_string()).collect();
    drop(busy);
    drop(c);
    forget_resources(&resources, &std::collections::HashSet::new());
    // Drawn again from the tiles kept, so a basemap's aren't asked for.
    crate::picture::forget();
    crate::draw::forget_boxes();
}

/// `template` once for each choice of a `{switch:…}` whose choices hold a `/`, which no other
/// filling does; any other template as it is.
fn switched(template: &str) -> Vec<String> {
    /// The most addresses one template stands for here.
    const MOST: usize = 256;
    let mut out = vec![template.to_string()];
    for part in template.split("{switch:").skip(1) {
        let Some((choices, _)) = part.split_once('}') else { continue };
        if !choices.contains('/') || out.len().saturating_mul(choices.split(',').count()) > MOST {
            continue;
        }
        let token = format!("{{switch:{choices}}}");
        out = out.iter().flat_map(|t| choices.split(',').map(|c| t.replacen(&token, c, 1))).collect();
    }
    out
}

/// Whether `url` asks what `template` does: its path is the template's with each `{…}` filled in,
/// and so are its query's parameters (names and values), in their order and with no others. A renderer asks for a
/// view's picture with a size, a box, a resolution and a system of its own, so those aren't
/// compared, whether the template has them or not.
fn made_from(template: &str, url: &str) -> bool {
    const RENDERERS: [&str; 11] =
        ["bbox", "width", "height", "size", "dpi", "format_options", "map_resolution", "crs", "srs", "bboxsr", "imagesr"];
    fn compared(query: &str) -> impl Iterator<Item = (&str, &str)> {
        query.split('&').filter(|part| !part.is_empty()).map(|part| part.split_once('=').unwrap_or((part, ""))).filter(|(name, _)| {
            let name = rustgis_data::address::percent_decode(name);
            !RENDERERS.iter().any(|r| name.eq_ignore_ascii_case(r))
        })
    }
    match (template.split_once('?'), url.split_once('?')) {
        (None, None) => filled(template, url),
        (Some((path, fixed)), Some((asked_path, query))) => {
            let mut asked = compared(query);
            filled(path, asked_path)
                && compared(fixed).all(|(name, value)| asked.next().is_some_and(|(n, v)| filled(name, n) && filled(value, v)))
                && asked.next().is_none()
        }
        _ => false,
    }
}

/// Whether `url` is `template` with each `{…}` filled in. A filling holds no `/`, so a template
/// doesn't take in the addresses of a deeper path.
fn filled(template: &str, url: &str) -> bool {
    let (head, mut rest) = match template.split_once('{') {
        Some((head, rest)) => (head, rest),
        None => return template == url,
    };
    let Some(mut url) = url.strip_prefix(head) else { return false };
    loop {
        let Some((_, after)) = rest.split_once('}') else { return false };
        let (literal, next) = match after.split_once('{') {
            Some((literal, next)) => (literal, Some(next)),
            None => (after, None),
        };
        let Some(next) = next else {
            return url.strip_suffix(literal).is_some_and(|filling| !filling.contains('/'));
        };
        // Placeholders side by side are one filling.
        if !literal.is_empty() {
            let Some((filling, tail)) = url.split_once(literal) else { return false };
            if filling.contains('/') {
                return false;
            }
            url = tail;
        }
        rest = next;
    }
}

/// Forgets every resource of `resources` ([`forgotten_as`]) as [`forget`] does, and every cached
/// answer whose canonical resource is one of `bases`. The cached answers are gone through once for
/// all of them, and so are the archives, COG tiles and remote files, each cache once. Reads under
/// way are kept, and [`request`]
/// and [`peek_from`] refuse what they complete under a wider reach.
fn forget_resources(resources: &std::collections::HashSet<String>, bases: &std::collections::HashSet<String>) {
    // First: a tile answered from here on is dropped, and one answered before goes with the rest.
    for url in resources {
        crate::mbtiles::forget_archive(url);
    }
    let mut c = lock();
    c.slots.retain(|k, s| {
        if !resources.contains(resource_of(k)) && !bases.contains(canonical_resource(k)) {
            return true;
        }
        s.other = None;
        matches!(s.entry, Entry::Pending) && !crate::mbtiles::is_tile(k)
    });
    c.bytes = c.slots.values().map(Slot::bytes).sum();
    drop(c);
    crate::pmtiles::forget_archives(resources);
    crate::cog::forget_files(resources);
    rustgis_data::source::remote::forget_files(resources);
    // Map tiles made from a service's pictures, kept only while one is missing or on its way,
    // and their plans: all are made again (those kept in the cache stay till `clear`).
    crate::warp::forget();
    crate::status::retain_urls(|url| !resources.contains(forgotten_as(resource_of(url))) && !bases.contains(canonical_resource(url)));
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Reloads just this archive, including pending reads, metadata, directories, handles and
/// derived styles. Call only after uncached validation succeeds. Older answers are discarded.
pub fn reload_archive(url: &str) {
    let resource = resource_of(url);
    let mut epochs = archive_epochs().lock().unwrap_or_else(|e| e.into_inner());
    let floor_advanced = epochs.bump(resource, next_archive_revision());
    {
        let mut c = lock();
        c.forget_archive(resource);
        if let Some(floor) = floor_advanced {
            c.forget_stale_pending(floor);
        }
    }
    let abandoned = crate::pmtiles::reload_archive(resource);
    let abandoned_untracked = floor_advanced.map(|_| crate::pmtiles::forget_untracked(&epochs.entries));
    crate::mbtiles::reload_archive(resource);
    crate::source::forget_archive(resource);
    crate::status::retain_urls(|u| resource_of(u) != resource);
    drop(epochs);
    // Dropping callbacks can complete tile answers and start queued reads: never under locks.
    drop(abandoned);
    drop(abandoned_untracked);
    notify();
}

fn next_archive_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Retire a COG header and its rendered tiles as one cache revision. The predicate only
/// changes the header table: no I/O or callbacks under the archive revision lock. A late
/// response from the retired header cannot remove a newer header or land old rendered tiles.
pub(crate) fn retire_cog(url: &str, retire: impl FnOnce() -> bool) {
    change_cog_header(url, || ((), retire()));
}

/// Header-table decisions and rendered-cache retirement share the completion lock. No I/O
/// or callbacks may run in `change`: returned actions run after releasing this lock.
pub(crate) fn change_cog_header<T>(url: &str, change: impl FnOnce() -> (T, bool)) -> T {
    let resource = resource_of(url);
    let mut epochs = archive_epochs().lock().unwrap_or_else(|e| e.into_inner());
    let (result, replaced) = change();
    let abandoned_untracked = if replaced {
        let floor_advanced = epochs.bump(resource, next_archive_revision());
        {
            let mut c = lock();
            c.forget_archive(resource);
            if let Some(floor) = floor_advanced {
                c.forget_stale_pending(floor);
            }
        }
        floor_advanced.map(|_| crate::pmtiles::forget_untracked(&epochs.entries))
    } else {
        None
    };
    drop(epochs);
    drop(abandoned_untracked);
    if replaced {
        notify();
    }
    result
}

/// Waits (up to `timeout`) for the fetches under way to finish. Native only: in the browser
/// fetches finish between frames, so this returns at once.
pub fn wait(timeout: Duration) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let start = Instant::now();
        while in_flight() > 0 && start.elapsed() < timeout {
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = timeout;
}

/// How long nothing more has to land, after something has, for [`wait_for_news`] to return.
#[cfg(not(target_arch = "wasm32"))]
const QUIET: Duration = Duration::from_millis(100);
/// How long [`wait_for_news`] waits at most once something has landed, however much more does
/// (other maps' fetches landing one after another).
#[cfg(not(target_arch = "wasm32"))]
const SETTLE: Duration = Duration::from_secs(1);

/// Waits (up to `timeout`) for the fetches under way to finish, or until something has landed
/// since the [`generation`] `since` (read before the caller last drew) and then nothing more for
/// a moment, or for a second at most: one drawing again with what came needn't wait for every
/// fetch in the process (another map's, a slow server's, one never answered). Native only.
pub fn wait_for_news(since: u64, timeout: Duration) {
    wait_for_news_unless(since, timeout, || false);
}

/// [`wait_for_news`], given up as soon as `stop` says so (an export cancelled meanwhile).
pub fn wait_for_news_unless(since: u64, timeout: Duration, stop: impl Fn() -> bool) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let start = Instant::now();
        let (mut seen, mut changed, mut news) = (since, Instant::now(), None);
        while in_flight() > 0 && start.elapsed() < timeout && !stop() {
            let now = generation();
            if now != seen {
                (seen, changed) = (now, Instant::now());
                news.get_or_insert(changed);
            }
            if news.is_some_and(|first: Instant| changed.elapsed() >= QUIET || first.elapsed() >= SETTLE) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (since, timeout, stop);
}

/// A waiting fetch: decode kind, diagnostics, statuses, archive revision, context, MBTiles epoch and reach.
type Job = (Want, Capture, &'static [u16], u64, Option<Still>, u64, crate::address::Reach);

fn queue() -> &'static Mutex<Queue<Job>> {
    static Q: OnceLock<Mutex<Queue<Job>>> = OnceLock::new();
    Q.get_or_init(Mutex::default)
}

/// Asks for a tile: fetched now when its server has room, else it waits its turn.
fn start(url: String, want: Want, omit: &'static [u16], epoch: u64, asked_at: u64, ceiling: crate::address::Reach) {
    let capture = Capture::current();
    let still = current_still();
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    let mut swept = Vec::new();
    let now = {
        let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
        let mut c = lock();
        let latest = c.latest.unwrap_or_else(Instant::now);
        let now =
            q.push(url, (want, capture, omit, epoch, still, asked_at, ceiling), |u| c.slots.get(u).map(|s| s.asked), latest, &mut swept);
        // Under the same lock as the choice: a tile asked for again meanwhile isn't forgotten.
        forget_dropped(&mut c, &swept);
        now
    };
    launch(now.into_iter().collect());
}

/// A fetch from `host` is over: starts the waiting tiles that take its place and forgets those
/// the map stopped asking for.
fn release(host: &str) {
    let next = {
        let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
        let mut c = lock();
        let latest = c.latest.unwrap_or_else(Instant::now);
        let next = q.done(host, |url| c.slots.get(url).map(|s| s.asked), latest);
        forget_dropped(&mut c, &next.drop);
        next
    };
    launch(next.start);
}

/// Forgets tiles dropped unfetched: no longer under way, and fetched again when next asked for.
/// Called holding the cache's lock taken to choose them, so a tile can't be asked for between.
fn forget_dropped(c: &mut Cache, dropped: &[Waiting<Job>]) {
    for w in dropped {
        if matches!(c.slots.get(&w.url), Some(Slot { entry: Entry::Pending, epoch, .. }) if *epoch == w.job.3) {
            forget_pending(c, &w.url);
        }
    }
    IN_FLIGHT.fetch_sub(dropped.len(), Ordering::Release);
}

/// Releases tiles that were selected to start but never launched (e.g. when launch is unwound
/// by a panic). Forgets their pending cache entries, frees their host reservations, safely releases
/// any queued jobs that would otherwise remain stranded when all active reservations empty, and
/// balances in_flight() accounting.
fn release_unstarted(unstarted: Vec<Waiting<Job>>) {
    if unstarted.is_empty() {
        return;
    }
    let mut stranded = Vec::new();
    {
        let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
        let mut c = lock();
        // Only this job's own pending slot: not one a newer request planted after an archive
        // reload (archive revision) or after its MBTiles file was forgotten.
        let own = |c: &Cache, w: &Waiting<Job>| {
            !crate::mbtiles::forgotten_since(&w.url, w.job.5)
                && matches!(c.slots.get(&w.url), Some(Slot { entry: Entry::Pending, epoch, .. }) if *epoch == w.job.3)
        };
        for w in &unstarted {
            if own(&c, w) {
                forget_pending(&mut c, &w.url);
            }
            stranded.extend(q.cancel(&w.host));
        }
        for s in &stranded {
            if own(&c, s) {
                forget_pending(&mut c, &s.url);
            }
        }
    }
    let total_released = unstarted.len() + stranded.len();
    IN_FLIGHT.fetch_sub(total_released, Ordering::Release);
    notify();
}

thread_local! {
    static TO_START: RefCell<Vec<Waiting<Job>>> = const { RefCell::new(Vec::new()) };
    static STARTING: Cell<bool> = const { Cell::new(false) };
}

/// Starts fetches one after another, never inside each other: a fetch can be over at once (a
/// local read, an archive that failed), and each one over starts the next waiting tile, so a
/// long queue would otherwise go as deep into the stack as it is long.
fn launch(jobs: Vec<Waiting<Job>>) {
    if !jobs.is_empty() {
        // Newest first: `pop` takes from the end.
        TO_START.with(|q| q.borrow_mut().extend(jobs.into_iter().rev()));
    }
    STARTING.with(|starting| {
        // Another call further up this thread is starting them already.
        if starting.replace(true) {
            return;
        }
        // Lowered however this ends: a fetcher that panics must not stop every later fetch,
        // and any selected but unstarted jobs must be released so pending states, host slots,
        // and in_flight() stay consistent.
        struct Lower<'a>(&'a Cell<bool>);
        impl Drop for Lower<'_> {
            fn drop(&mut self) {
                self.0.set(false);
                let unstarted = TO_START.with(|q| std::mem::take(&mut *q.borrow_mut()));
                release_unstarted(unstarted);
            }
        }
        let _lower = Lower(starting);
        while let Some(w) = TO_START.with(|q| q.borrow_mut().pop()) {
            let (want, capture, omit, epoch, still, asked_at, ceiling) = w.job;
            let _scope = capture.enter();
            with_optional_still(still, || fetch_tile(w.url, w.host, want, omit, epoch, asked_at, ceiling));
        }
    });
}

/// A tile fetch's answer: stored once it comes, and however the fetch ends (answered, dropped
/// unanswered by its fetcher, or unwound by a panic) its server's place goes to the next tile
/// and the fetch no longer counts as under way.
struct Answer {
    key: String,
    host: String,
    entry: Option<Entry>,
    epoch: u64,
    /// When the tile was asked for, for an MBTiles file forgotten since (`land`).
    asked_at: u64,
    /// The reach the fetch was allowed, for a read begun before its resource was restricted (`land`).
    ceiling: crate::address::Reach,
}

impl Answer {
    /// Stored when the answer is dropped, after the fetch.
    fn set(&mut self, entry: Entry) {
        self.entry = Some(entry);
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if_archive_current(&self.key, self.epoch, || land(&self.key, self.entry.take(), self.asked_at, self.ceiling));
        release(&self.host);
        finished();
    }
}

/// Keeps what a fetch asked for at `asked_at` answered. A tile of an MBTiles file forgotten since may be
/// of the old file, so it is dropped. Its slot went with the forget: one there now is a newer read's.
/// One asked for before a [`sign_out`] may have been read with the login that ended: dropped too, and
/// its slot, which the sign-out's clear kept pending, forgotten so the tile is asked for again.
fn land(key: &str, entry: Option<Entry>, asked_at: u64, ceiling: crate::address::Reach) {
    if entry.is_some() && login_gone(key) {
        return;
    }
    // Under the lock [`forget`] takes after recording the file: if that hasn't been recorded yet,
    // what is stored here goes with the slots it removes next.
    let mut c = lock();
    if crate::mbtiles::forgotten_since(key, asked_at) {
        return;
    }
    // A read begun before its resource was restricted to public addresses may have connected to a
    // local one, so its answer is not kept. Checked under the lock: the restriction is recorded
    // before its [`forget`] takes the lock, so a read that lands after it is seen here.
    let restricted = ceiling != crate::address::Reach::Public && ceiling_for(key) == crate::address::Reach::Public;
    // Asked for before the record of forgotten files was emptied, so it can't be told: read again.
    // Asked for before a sign-out: read again, with whatever login is current now. Checked under
    // the lock: the sign-out is recorded before its clear takes it.
    let stale = crate::mbtiles::asked_before_emptied(key, asked_at) || signed_out_since(asked_at);
    match entry.filter(|_| !restricted && !stale) {
        Some(entry) => keep_for(&mut c, key, entry, ceiling),
        // Never answered (or dropped by the fetcher): forgotten, fetched again when asked for.
        None => {
            forget_pending(&mut c, key);
        }
    }
}

/// Retains the initiating lifetime through deferred decoding. Retired results are forgotten;
/// only live successes and resource failures from the current archive revision are shared.
fn fetch_tile(url: String, host: String, want: Want, omit: &'static [u16], epoch: u64, asked_at: u64, ceiling: crate::address::Reach) {
    let owner = current_still();
    let local = crate::pmtiles::is_tile(&url) || crate::cog::is_tile(&url) || crate::mbtiles::is_tile(&url);
    let answer = Answer { key: url.clone(), host, entry: None, epoch, asked_at, ceiling };
    if archive_epoch(&url) != epoch {
        return;
    }
    let done: FetchedDone = Box::new(move |fetched| {
        let (bytes, origin) = match fetched {
            Ok(f) => (Ok(f.bytes), (!local).then_some(f.origin)),
            Err(e) => (Err(e), None),
        };
        // Shared archive reads can answer under another loader's narrower lifetime. Retain
        // that floor with this tile's owner before a browser decoder suspends completion.
        let still = with_optional_still(owner, current_still);
        if matches!(&bytes, Err(e) if e == DROPPED) {
            return;
        }
        // Stored once decoded, which the browser's decoder may finish later (the answer is held
        // till then, and dropped unanswered if the decoder never calls back).
        let settle = move |decoded: Result<Payload, String>| {
            let mut answer = answer;
            answer.set(match decoded {
                Ok(_) if check_still(&still).is_err() => return,
                Ok(p) => {
                    let size = payload_bytes(&p);
                    Entry::Ready(Arc::new(p), size, origin)
                }
                // The browser's decoder may answer after the initiating owner was retired.
                Err(e) if !keep_failure(&e, &still) => return,
                Err(e) => {
                    log::debug!("{}", crate::logins::scrub_error(&rustgis_data::diagnostics::message_with_address(&answer.key, &e)));
                    // Refused until a time its server gave: the map draws again then.
                    if let Some(wait) = retry_after(&e) {
                        notify_at(Instant::now() + wait);
                    }
                    Entry::Failed(e, Instant::now())
                }
            });
        };
        let decoder = image_decoder().lock().unwrap_or_else(|e| e.into_inner()).clone();
        decode_with(bytes, want, decoder.as_deref(), settle);
    });
    if !local {
        fetch_reached(url, ceiling, done, omit);
        return;
    }
    let origin = crate::address::Origin::named(&url);
    let done: Done = Box::new(move |r| done(r.map(|bytes| Fetched { validators: Default::default(), bytes, origin })));
    // A tile from a PMTiles archive is read from the archive, by range.
    if crate::pmtiles::is_tile(&url) {
        crate::pmtiles::fetch(&url, done);
        return;
    }
    // A tile of a cloud-optimised GeoTIFF is drawn from the file's tiles, read by range.
    if crate::cog::is_tile(&url) {
        crate::cog::fetch(&url, done);
        return;
    }
    // A tile from an MBTiles archive is read from the file, or the upload in memory.
    if crate::mbtiles::is_tile(&url) {
        crate::mbtiles::fetch(&url, done);
        return;
    }
    fetch_bytes(url, done, omit);
}

/// Decodes what a fetch gave as `want` and hands it to `settle`: a picture through `decoder`, if
/// one is set (see [`set_image_decoder`]), which may answer later.
fn decode_with(
    bytes: Result<Vec<u8>, String>,
    want: Want,
    decoder: Option<&ImageDecoder>,
    settle: impl FnOnce(Result<Payload, String>) + Send + 'static,
) {
    match (bytes, decoder) {
        (Ok(b), Some(decoder)) if want == Want::Image && b.len() <= MAX_BYTES && encoded_picture(&b) => decoder(
            b,
            Box::new(move |r| {
                settle(match r {
                    // The browser read it as a picture: a failure here isn't a document.
                    Ok(raw) => decode_image(&raw).map(Payload::Image),
                    Err(b) => decode(&b, want),
                })
            }),
        ),
        (bytes, _) => settle(bytes.and_then(|b| decode(&b, want))),
    }
}

/// Marks the part of an address that asks for a byte range, `#rustgis-range=<first>-<last>`:
/// a fragment, so it never reaches the server, which gets a `Range` header instead.
pub const RANGE: &str = "#rustgis-range=";

/// Length of an inclusive byte range `a..=b`, or `None` when `a > b` or `b - a + 1` overflows `u64`.
pub fn range_len(a: u64, b: u64) -> Option<u64> {
    b.checked_sub(a)?.checked_add(1)
}

/// The octets a `Content-Range` header says an answer holds, and the file's length when it gives
/// one (`bytes 200-299/1000`: 200, 299 and 1000); none when it can't be read (`bytes */1000`,
/// another unit).
fn content_range_span(header: &str) -> Option<(u64, u64, Option<u64>)> {
    let header = header.trim();
    let rest = header.get(..5).filter(|unit| unit.eq_ignore_ascii_case("bytes")).and(header.get(5..))?.trim_start();
    let (span, total) = match rest.split_once('/') {
        Some((span, total)) => (span, total.trim().parse().ok()),
        None => (rest, None),
    };
    let (a, b) = span.split_once('-')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
}

/// Why a `206 Partial Content` for the octets `a..=b` isn't them: its `Content-Range` starts at
/// another octet, runs past `b`, is inverted, or stops before `b` while the file goes on past it.
/// It may stop sooner at the file's end, or when it doesn't give the file's length (`/*`). No
/// header, or one that can't be read, says nothing against it.
pub fn other_octets((a, b): (u64, u64), content_range: Option<&str>) -> Option<String> {
    let (from, to, total) = content_range.and_then(content_range_span)?;
    let short = to < b && total.is_some_and(|len| to.saturating_add(1) < len);
    (from != a || to > b || to < from || short).then(|| format!("the server answered octets {from}-{to}, not the {a}-{b} asked for"))
}

/// Why a `206 Partial Content` for the file's last `n` octets isn't them (#4590): its
/// `Content-Range` ends before the file does, holds more than `n`, is inverted, or holds fewer
/// without starting at the file's first octet (a shorter answer is kept as the whole file, by
/// `Remote::insert_tail`). Where it doesn't give the file's length (`/*`), it isn't known to end
/// before it; no header, or one that can't be read, says nothing against it.
pub fn other_tail(n: u64, content_range: Option<&str>) -> Option<String> {
    let (from, to, total) = content_range.and_then(content_range_span)?;
    let fits = range_len(from, to).is_some_and(|len| len == n || (from == 0 && len < n));
    let last = total.is_none_or(|total| to.checked_add(1) == Some(total));
    (!fits || !last).then(|| format!("the server answered octets {from}-{to}, not the last {n} asked for"))
}

/// Why a `206 Partial Content` isn't the part asked for, the octets `range` or the last `tail`
/// ones, by its `Content-Range` ([`other_octets`], [`other_tail`]).
pub fn other_part(range: Option<(u64, u64)>, tail: Option<u64>, content_range: Option<&str>) -> Option<String> {
    match (range, tail) {
        (Some(asked), _) => other_octets(asked, content_range),
        (None, Some(n)) => other_tail(n, content_range),
        (None, None) => None,
    }
}

/// The most octets a `206 Partial Content` may hold, decoded: those of the part asked for. None
/// when no part was, or when it is the whole file and may be stored gzipped: its range is then
/// counted in the octets it takes (RFC 9110), and what it decodes to may be more. A page can't
/// always read `Content-Range`; there, only a body decoded to more than its `Content-Length` passes it.
pub fn part_len(range: Option<(u64, u64)>, tail: Option<u64>, content_range: Option<&str>, content_length: Option<u64>) -> Option<u64> {
    let len = range.map_or(tail, |(a, b)| range_len(a, b))?;
    let whole = match content_range.and_then(content_range_span) {
        Some((from, to, total)) => {
            from == 0 && total.is_some_and(|total| to.checked_add(1) == Some(total)) && content_length.is_none_or(|sent| sent <= len)
        }
        None => range.is_none_or(|(a, _)| a == 0) && content_length.is_some_and(|sent| sent <= len),
    };
    (!whole).then_some(len)
}

/// Why a `206 Partial Content` whose body is longer than [`part_len`] is refused, whatever its
/// `Content-Range` says (#4590).
pub fn longer_part(range: Option<(u64, u64)>, tail: Option<u64>) -> String {
    let asked = match (range, tail) {
        (Some((a, b)), _) => format!("{a}-{b}"),
        (None, n) => format!("last {}", n.unwrap_or_default()),
    };
    format!("the server answered more octets than the {asked} asked for")
}

/// Why a `206 Partial Content` for a part asked for, whose body is `got` octets, is refused as cut
/// short (#4590): its `Content-Range` names more. Fewer last bytes are read as a whole, shorter
/// file. An answer naming the whole file is refused only where its `Content-Length` is known and
/// less too: stored gzipped, it may decode to fewer octets than it takes. No header, or one that
/// can't be read, says nothing against it.
pub fn short_part(content_range: Option<&str>, content_length: Option<u64>, got: u64) -> Option<String> {
    let (from, to, total) = content_range.and_then(content_range_span)?;
    let whole = from == 0 && total.is_some_and(|total| to.checked_add(1) == Some(total));
    let got = if whole { content_length?.max(got) } else { got };
    (got < range_len(from, to)?).then(|| format!("the server answered {got} octets, not all of the {from}-{to} it says it did"))
}

/// Splits an address into the address to fetch and the byte range it asks for, if any.
pub fn split_range(url: &str) -> (&str, Option<(u64, u64)>) {
    match url.rsplit_once(RANGE) {
        Some((base, r)) => match r.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))) {
            Some((a, b)) if a <= b => (base, Some((a, b))),
            _ => (url, None),
        },
        None => (url, None),
    }
}

/// Marks an address asking for the file's last bytes, `#rustgis-tail=<n>` (`Range: bytes=-n`),
/// where its length isn't known (a GeoParquet's footer). A shorter answer is the whole file.
pub const TAIL: &str = "#rustgis-tail=";

/// Splits an address into the address to fetch and how many of its last bytes it asks for, if any.
pub fn split_tail(url: &str) -> (&str, Option<u64>) {
    match url.rsplit_once(TAIL) {
        Some((base, n)) => match n.parse::<u64>() {
            Ok(n) if n > 0 => (base, Some(n)),
            _ => (url, None),
        },
        None => (url, None),
    }
}

/// Starts an address that [`download`] made: the fetchers take up to [`MAX_DOWNLOAD`] bytes for
/// it, and [`MAX_BYTES`] (a tile) for any other. No tile, style or archive address can start with
/// it: those pass `address::check`, which takes only `http(s)://` ones.
pub const DOWNLOAD: &str = "rustgis-download:";
const LIMITED_DOWNLOAD: &str = "rustgis-download-limit:";
// A bounded Test Connection read, not a long user download, even at local reach.
const TILE_SAMPLE: &str = "rustgis-tile-sample:";
const DOCUMENT_TEST: &str = "rustgis-document-test:";

/// Whether the fetcher must get a fresh answer for the login being tested.
pub fn is_login_test(url: &str) -> bool {
    (url.starts_with(DOCUMENT_TEST) || url.starts_with(TILE_SAMPLE)) && rustgis_data::login_address::is_wrapper(split_download_limit(url).0)
}

/// The most bytes a data download may have.
pub const MAX_DOWNLOAD: usize = if cfg!(target_arch = "wasm32") { 256 << 20 } else { 512 << 20 };

/// Splits an address into the address to fetch and whether it is a download ([`DOWNLOAD`]).
pub fn split_download(url: &str) -> (&str, bool) {
    let (url, limit) = split_download_limit(url);
    (url, limit.is_some())
}

/// Splits a download marker, including a caller's smaller byte budget. Fetchers must enforce
/// this limit while reading, before allocating the whole response.
pub fn split_download_limit(url: &str) -> (&str, Option<usize>) {
    if let Some(url) = url.strip_prefix(TILE_SAMPLE) {
        return (url, Some(MAX_BYTES));
    }
    if let Some(marked) = url.strip_prefix(LIMITED_DOWNLOAD).or_else(|| url.strip_prefix(DOCUMENT_TEST))
        && let Some((limit, url)) = marked.split_once(':')
        && let Ok(limit) = limit.parse::<usize>()
    {
        return (url, Some(limit.min(MAX_DOWNLOAD)));
    }
    match url.strip_prefix(DOWNLOAD) {
        Some(u) => (u, Some(MAX_DOWNLOAD)),
        None => (url, None),
    }
}

/// Whether the browser gives up a fetch of `url` that stalls, as an installed fetcher is handed it
/// with `ceiling`. Tiles and documents are given up. So is a download kept to internet addresses
/// ([`download_public_limited`]): its address comes from data, like a picture for the pop-up.
/// A part of a file read in place (a byte range, or its last bytes) is given up too, as each read
/// holds its place in the app's reads under way until its parts land (#3539). A whole download
/// the user named is not given up.
pub fn gives_up_when_stalled(url: &str, ceiling: crate::address::Reach) -> bool {
    let (rest, limit) = split_download_limit(url);
    let (rest, tail) = split_tail(rest);
    let part = tail.is_some() || split_range(rest).1.is_some();
    url.starts_with(TILE_SAMPLE) || limit.is_none() || part || ceiling == crate::address::Reach::Public
}

pub(crate) fn download_address(url: &str, max: usize) -> String {
    if max >= MAX_DOWNLOAD { format!("{DOWNLOAD}{url}") } else { format!("{LIMITED_DOWNLOAD}{max}:{url}") }
}

/// Failure-only diagnostics shared by the native transport and browser fetch implementation.
/// Keep the original request address (including range markers) here, never its body or secrets
/// from request headers. The diagnostics history sanitizes all retained text.
pub struct RequestDiagnostics<'a> {
    url: &'a str,
    method: &'static str,
    capture: rustgis_data::diagnostics::Capture,
    started: Instant,
    status: Option<u16>,
    timed_out: bool,
    /// Unsent policy refusals are repeated by redraw, not distinct transport attempts.
    once: bool,
    /// Statuses the caller expects (a tile past a map's edge, a store's absent chunk): their
    /// failures aren't recorded one by one, as each would flood the history. One note per server
    /// says that they're omitted ([`rustgis_data::diagnostics::Capture::note_absence`]).
    omit: &'static [u16],
}

impl<'a> RequestDiagnostics<'a> {
    pub fn new(url: &'a str, method: &'static str) -> Self {
        Self::with_capture(url, method, rustgis_data::diagnostics::Capture::current())
    }

    /// Keeps the request's initiating owner across a queue hop or an async browser task.
    pub fn with_capture(url: &'a str, method: &'static str, capture: rustgis_data::diagnostics::Capture) -> Self {
        Self { url, method, capture, started: Instant::now(), status: None, timed_out: false, once: false, omit: &[] }
    }

    /// Statuses whose failures are expected answers, noted once per server, not recorded each
    /// (a tile past a map's edge, a store's absent chunk).
    pub fn omit_statuses(&mut self, omit: &'static [u16]) {
        self.omit = omit;
    }

    /// A new hop has no status until it actually receives headers.
    pub fn sending(&mut self) {
        self.status = None;
    }

    pub fn answered(&mut self, status: u16) {
        // Browser opaque responses expose 0, which is not an observed HTTP status.
        self.status = (100..=599).contains(&status).then_some(status);
    }

    /// Only a transport's own timer may establish a timeout, not an opaque browser error.
    pub fn timed_out(&mut self) {
        self.timed_out = true;
    }

    /// A request's result, its failure recorded ([`Self::failed`]) on the way through.
    pub fn record<T>(&self, result: Result<T, Failure>) -> Result<T, Failure> {
        result.inspect_err(|failure| self.failed(failure))
    }

    pub fn failed(&self, failure: &Failure) {
        use crate::failure::Reason;
        use rustgis_data::diagnostics::{Network, NetworkKind};
        if failure.message == DROPPED || failure.message.contains(CANCELLED_READ) {
            return;
        }
        // The address as asked for, without the download and range markers this module adds.
        let (url, _) = split_download_limit(self.url);
        let (url, tail) = split_tail(url);
        let (url, range) = split_range(url);
        // A request carrying a login is recorded by its plain address and scrubbed text: neither
        // the binding that names the login nor a credential belongs in the history.
        let carried = rustgis_data::login_address::is_wrapper(url);
        let url = crate::logins::inner(url);
        let url = if rustgis_data::login_address::is_wrapper(url) { "[address omitted]" } else { url };
        let clean = |text: &str| {
            if carried || text.contains(rustgis_data::login_address::PREFIX) { crate::logins::scrub_error(text) } else { text.to_string() }
        };
        // A status the caller expects is an answer, not a failure for the history; a caller
        // that treats the refusal as an error says so itself. One bounded record per server says
        // the omission, so a misconfigured tile source isn't silent.
        if let Some(status) = self.status
            && self.omit.contains(&status)
        {
            self.capture.note_absence(self.method, url, status);
            return;
        }
        let mut details = match (range, tail) {
            (Some((a, b)), _) => format!("Range: bytes={a}-{b}\n"),
            (_, Some(n)) => format!("Range: bytes=-{n}\n"),
            _ => String::new(),
        };
        // Explicitly exclude Answer::excerpt: an arbitrary server response is not diagnostics.
        // Each header is redacted on its own line: a credential header (`www-authenticate`) ends
        // redaction of the text it is in, which would drop the headers after it.
        if let Some(answer) = &failure.answer {
            for (name, value) in &answer.headers {
                if crate::failure::KEPT_HEADERS.contains(&name.as_str()) {
                    details.push_str(&rustgis_data::diagnostics::redact(&clean(&format!("{name}: {value}"))));
                    details.push('\n');
                }
            }
        }
        let kind = if self.timed_out {
            NetworkKind::Timeout
        } else {
            match failure.reason {
                Reason::Timeout => NetworkKind::Timeout,
                Reason::Unreachable => NetworkKind::Connection,
                _ if self.status.is_some_and(|status| status >= 300) => NetworkKind::Http,
                _ => NetworkKind::Other,
            }
        };
        let message = failure.message.contains(url).then(|| rustgis_data::diagnostics::with_address_sanitized(url, &failure.message));
        let message = clean(message.as_deref().unwrap_or(&failure.message));
        let network = Network {
            url: url.to_string(),
            method: self.method.to_string(),
            status: self.status,
            duration_ms: (!self.once).then(|| self.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64),
            kind,
        };
        if self.once {
            self.capture.network_failure_once("Network", &message, &clean(&details), network);
        } else {
            self.capture.network_failure("Network", &message, &clean(&details), network);
        }
    }
}

/// Whether a read-queue worker's read of `url` is a file's first (#3938): a range from byte 0 (a
/// cloud-optimized GeoTIFF's or a PMTiles archive's header), a read of its last bytes ([`TAIL`], a
/// GeoParquet's footer, #3892) or a connection's test tile. A refusal of one says what the server answered.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn first_read(url: &str) -> bool {
    let plain = split_download_limit(url).0;
    url.starts_with(TILE_SAMPLE) || split_tail(plain).1.is_some() || split_range(plain).1.is_some_and(|(a, _)| a == 0)
}

pub use rustgis_data::source::remote::own_words;

/// The HTTP status a fetch's error is, if it is one: the whole message, as the native fetcher
/// (`http status: 404`) and the browser's (`HTTP 404`) give it — never a number found inside
/// another message (an address can hold "404").
pub fn http_status(error: &str) -> Option<u16> {
    let e = error.trim();
    let rest = e.strip_prefix("http status: ").or_else(|| e.strip_prefix("HTTP "))?;
    // The status, and nothing after it but what the server answered (`: …`, see
    // [`crate::failure::Failure::text`]) or how long to wait (see [`retry_after`]).
    let (code, after) = rest.split_at_checked(3)?;
    let known = after.is_empty() || after.starts_with(": ") || (after.starts_with(" (retry after ") && retry_after(after).is_some());
    (known && code.bytes().all(|b| b.is_ascii_digit())).then(|| code.parse().ok()).flatten()
}

/// Whether a download failed only because its answer passed the caller's limit, as the native
/// fetcher (`larger than 16 bytes`) and the browser's (also `64 bytes is too large`) say it: the
/// server did give the document.
pub fn past_limit(error: &str) -> bool {
    let error = own_words(error);
    let count = error.strip_suffix(" bytes is too large").map(|e| e.rsplit(' ').next().unwrap_or(e));
    crate::remote::is_larger_than(error) || count.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Downloads a file the user named (data added by its web address): up to [`MAX_DOWNLOAD`]
/// bytes, uncached, off the frame (a thread natively, the browser's fetch on the web), counted as
/// a fetch under way.
pub fn download(url: &str, done: Done) {
    download_limited(url, MAX_DOWNLOAD, done);
}

/// Like [`download`], with a smaller budget enforced by the native and browser fetchers.
pub fn download_limited(url: &str, max: usize, done: Done) {
    download_limited_omitting(url, max, &[], done);
}

/// Like [`download_limited`], but a status in `omit` is an expected answer: its failure isn't
/// recorded, only noted once per server (a file that may not be there, which the caller handles).
pub fn download_limited_omitting(url: &str, max: usize, omit: &'static [u16], done: Done) {
    download_detailed_within(url, max, DOWNLOAD_TIMEOUT, omit, Box::new(move |r| done(r.map_err(|f| f.coded_text()))));
}

/// Like [`download_limited`], giving up after `timeout` natively (the browser's fetch keeps its
/// own): a small answer that mustn't hold a thread for long (an ArcGIS layer's description).
pub fn download_within(url: &str, max: usize, timeout: std::time::Duration, done: Done) {
    download_detailed_within(url, max, timeout, &[], Box::new(move |r| done(r.map_err(|f| f.coded_text()))));
}

/// How long a download off the frame may take natively.
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(900);

/// Like [`download_limited`], telling what is known of a failure (#509): the status, the headers
/// that say who answered and an excerpt of the answer. The browser's fetch tells only the
/// status, read back from its error.
pub fn download_detailed(url: &str, max: usize, done: DoneDetailed) {
    download_detailed_within(url, max, DOWNLOAD_TIMEOUT, &[], done);
}

/// Like [`download_detailed`], preserving the final post-redirect [`crate::address::Origin`] and
/// observed network reach alongside the bytes: for a service's document, whose links reach only as
/// far as it did.
pub fn download_detailed_with_origin(url: &str, max: usize, done: DoneFetchedDetailed) {
    download_fetched_reaching(url, max, DOWNLOAD_TIMEOUT, &[], Reaching::Any, done);
}

/// Tests a connection's first document with a one-minute native timeout and the usual byte limit.
/// A linked document can set its own limits.
pub fn download_test_document(url: &str, limits: Option<(usize, Duration)>, done: DoneFetchedDetailed) {
    let (marked, timeout) = test_document_request(url, limits);
    download_marked_reaching(url, marked, timeout, &[], Reaching::Any, done);
}

fn test_document_request(url: &str, limits: Option<(usize, Duration)>) -> (String, Duration) {
    let (max, timeout) = limits.unwrap_or((MAX_DOWNLOAD, Duration::from_secs(60)));
    (format!("{DOCUMENT_TEST}{max}:{url}"), timeout)
}

/// Like [`download_within`], preserving the final post-redirect [`crate::address::Origin`] and
/// observed network reach alongside the bytes.
pub fn download_within_with_origin(url: &str, max: usize, timeout: std::time::Duration, done: FetchedDone) {
    download_fetched_reaching(url, max, timeout, &[], Reaching::Any, Box::new(move |r| done(r.map_err(|f| f.coded_text()))));
}

/// Like [`download_limited`], connecting no wider than `ceiling` and giving up after `timeout`
/// natively (the usual download's when none), preserving the final post-redirect
/// [`crate::address::Origin`] and observed network reach alongside the bytes: a paged read's
/// next page is held to where the page before it was read, without recording its address
/// ([`restrict_to_public`]).
pub fn download_limited_reaching_with_origin(
    url: &str,
    max: usize,
    timeout: Option<std::time::Duration>,
    ceiling: crate::address::Reach,
    done: FetchedDone,
) {
    let reaching = if ceiling == crate::address::Reach::Public { Reaching::Public } else { Reaching::Any };
    let timeout = timeout.unwrap_or(DOWNLOAD_TIMEOUT);
    download_fetched_reaching(url, max, timeout, &[], reaching, Box::new(move |r| done(r.map_err(|f| f.coded_text()))));
}

/// Like [`download`], preserving the final post-redirect [`crate::address::Origin`] and observed
/// network reach alongside the downloaded bytes.
pub fn download_with_origin(url: &str, done: FetchedDone) {
    download_fetched_reaching(
        url,
        MAX_DOWNLOAD,
        DOWNLOAD_TIMEOUT,
        &[],
        Reaching::Any,
        Box::new(move |r| done(r.map_err(|f| f.coded_text()))),
    );
}

/// Like [`download_public`], preserving the final post-redirect [`crate::address::Origin`] and
/// observed network reach alongside the downloaded bytes.
pub fn download_public_with_origin(url: &str, done: FetchedDone) {
    download_fetched_reaching(
        url,
        MAX_DOWNLOAD,
        DOWNLOAD_TIMEOUT,
        &[],
        Reaching::Public,
        Box::new(move |r| done(r.map_err(|f| f.coded_text()))),
    );
}

/// Like [`download`], connecting only to public internet addresses: for data or catalog documents
/// whose address came from another web document rather than directly from the user.
pub fn download_public(url: &str, done: Done) {
    download_public_limited(url, MAX_DOWNLOAD, done);
}

/// Like [`download_limited`], connecting natively only to internet addresses (as
/// [`download_public_within`], off the frame): a name, or a redirect to one, that resolves to this
/// computer or the local network is refused when it is resolved. For an address that comes from
/// data rather than the user (a picture named in a feature's values), which mustn't be able to
/// reach local services. An installed fetcher (the browser's) is handed the internet-only ceiling.
pub fn download_public_limited(url: &str, max: usize, done: Done) {
    download_public_limited_omitting(url, max, &[], done);
}

/// Like [`download_public_limited`], with expected HTTP statuses omitted from failure diagnostics.
pub fn download_public_limited_omitting(url: &str, max: usize, omit: &'static [u16], done: Done) {
    download_reaching(url, max, DOWNLOAD_TIMEOUT, omit, Reaching::Public, Box::new(move |r| done(r.map_err(|f| f.coded_text()))));
}

/// Which addresses a native download may connect to.
#[derive(Clone, Copy)]
enum Reaching {
    /// Wherever the address's name resolves (the user named it).
    Any,
    /// Only internet addresses, judged where names resolve and redirects lead.
    Public,
}

/// Called once with a download's bytes and where they came from, or what is known of its failure.
pub type DoneFetchedDetailed = Box<dyn FnOnce(Result<Fetched, Failure>) + Send>;

/// Like [`download_detailed`], giving up after `timeout` natively; a status in `omit` isn't
/// recorded as a failure.
pub fn download_detailed_within(url: &str, max: usize, timeout: std::time::Duration, omit: &'static [u16], done: DoneDetailed) {
    download_reaching(url, max, timeout, omit, Reaching::Any, done);
}

/// [`download_detailed_within`], natively connecting only where `reaching` allows.
fn download_reaching(url: &str, max: usize, timeout: std::time::Duration, omit: &'static [u16], reaching: Reaching, done: DoneDetailed) {
    download_fetched_reaching(url, max, timeout, omit, reaching, Box::new(move |r| done(r.map(|f| f.bytes))));
}

fn download_fetched_reaching(
    url: &str,
    max: usize,
    timeout: std::time::Duration,
    omit: &'static [u16],
    reaching: Reaching,
    done: DoneFetchedDetailed,
) {
    download_marked_reaching(url, download_address(url, max), timeout, omit, reaching, done);
}

fn download_marked_reaching(
    url: &str,
    marked: String,
    timeout: std::time::Duration,
    omit: &'static [u16],
    reaching: Reaching,
    done: DoneFetchedDetailed,
) {
    if let Err(e) = check_current() {
        done(Err(Failure::new(url, e)));
        return;
    }
    let reaching = if ceiling_for(url) == crate::address::Reach::Public { Reaching::Public } else { reaching };
    let ceiling = match reaching {
        Reaching::Any => crate::address::Reach::Local,
        Reaching::Public => crate::address::Reach::Public,
    };
    let still = current_still();
    let done: DoneFetchedDetailed = Box::new(move |r| with_optional_still(still, || done(r)));
    if let Err(e) = crate::address::check_reach(url, ceiling) {
        done(Err(Failure::new(url, e)));
        return;
    }
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    // The failure names the address asked for, not the marked one fetched.
    let asked = url.to_string();
    let done: DoneFetchedDetailed = Box::new(move |r| {
        let r = crate::logins::check(&asked).map_err(|e| Failure::new(&asked, e)).and(r);
        done(
            r.map(|mut f| {
                f.origin = f.origin.narrow_reach(ceiling);
                f
            })
            .map_err(|f| Failure { url: crate::logins::inner(&asked).to_string(), ..f }),
        );
        finished();
    });
    let f = fetcher().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match f {
        Some(f) => f(marked.clone(), ceiling, Box::new(move |r| done(r.map_err(|e| Failure::new(&marked, e)))), omit),
        None => match reaching {
            Reaching::Any => native::download_fetched_within(marked, timeout, omit, done),
            Reaching::Public => native::download_fetched_public_within(marked, timeout, omit, done),
        },
    }
}

/// How long a download the caller waits for may take: commands run where the app waits too (the
/// AI Assistant's), so a large file comes through Home › Add › Add Data › From URL, which downloads off the
/// frame.
#[cfg(not(target_arch = "wasm32"))]
pub const BLOCKING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Downloads a file the user named, waiting for it (at most [`BLOCKING_TIMEOUT`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking(url: &str) -> Result<Vec<u8>, String> {
    download_blocking_limited(url, MAX_DOWNLOAD)
}

/// Like [`download_blocking`], but reads at most `max` bytes plus one overflow sentinel.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_limited(url: &str, max: usize) -> Result<Vec<u8>, String> {
    download_blocking_within(url, max, BLOCKING_TIMEOUT).map_err(large_file_hint)
}

/// Like [`download_blocking`], but a status in `omit` is an expected answer: its failure isn't
/// recorded, only noted once per server (a store's absent chunk, which the caller counts itself).
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_omitting(url: &str, omit: &'static [u16]) -> Result<Vec<u8>, String> {
    download_blocking_omitting_within(url, MAX_DOWNLOAD, BLOCKING_TIMEOUT, omit).map_err(large_file_hint)
}

/// [`download_blocking_omitting`] reaching no wider than `ceiling` (a file of a store, within the
/// store's reach), nor than [`ceiling_for`] its own address.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_omitting_at(url: &str, omit: &'static [u16], ceiling: crate::address::Reach) -> Result<Vec<u8>, String> {
    download_blocking_with_origin_within(url, MAX_DOWNLOAD, BLOCKING_TIMEOUT, omit, ceiling).map(|f| f.bytes).map_err(large_file_hint)
}

/// What [`large_file_hint`] adds, after a space, to the end of a waited-for download's timeout:
/// where a large file goes instead. A line that says the transport's words in plain ones keeps it
/// after them.
pub const LARGE_FILE_HINT: &str = "(a large file: add it with Home › Add › Add Data › From URL, which downloads in the background)";

/// A waited-for download's error, with where a large file goes instead when it timed out.
#[cfg(not(target_arch = "wasm32"))]
pub fn large_file_hint(e: String) -> String {
    // A refusal isn't a timeout, whatever the server's answer says.
    if http_status(&e).is_none() && (e.contains("timeout") || e.contains("timed out")) { format!("{e} {LARGE_FILE_HINT}") } else { e }
}

/// Like [`download_blocking_limited`], giving up after `timeout` (with the bare error).
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_within(url: &str, max: usize, timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    download_blocking_omitting_within(url, max, timeout, &[])
}

/// Like [`download_blocking_within`], but a status in `omit` is an expected answer: its failure
/// isn't recorded, only noted once per server (a store's absent chunk, which the caller counts
/// itself).
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_omitting_within(
    url: &str,
    max: usize,
    timeout: std::time::Duration,
    omit: &'static [u16],
) -> Result<Vec<u8>, String> {
    download_blocking_with_origin_within(url, max, timeout, omit, ceiling_for(url)).map(|f| f.bytes)
}

/// Downloads while preserving the final address and transport-observed reach.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_with_origin(url: &str) -> Result<Fetched, String> {
    download_blocking_with_origin_within(url, MAX_DOWNLOAD, BLOCKING_TIMEOUT, &[], ceiling_for(url))
}

/// Downloads with an explicit reach ceiling, budget and timeout, retaining provenance.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_with_origin_within(
    url: &str,
    max: usize,
    timeout: std::time::Duration,
    omit: &'static [u16],
    ceiling: crate::address::Reach,
) -> Result<Fetched, String> {
    let ceiling = ceiling.narrow(ceiling_for(url));
    crate::address::check_reach(url, ceiling)?;
    let agent = if ceiling == crate::address::Reach::Public { native::public_agent(timeout) } else { native::download_agent(timeout) };
    native::fetch_answer(&agent, &download_address(url, max), ceiling, true, omit).map_err(|f| f.coded_text())
}

/// Downloads `url` into `out` a chunk at a time, never holding the body: up to `cap` bytes (not
/// bound by [`MAX_DOWNLOAD`], which is for what is held in memory), giving up after `timeout`, and
/// reaching no wider than `ceiling` (nor than [`ceiling_for`] the address). Returns the bytes
/// written. `out` may hold part of a failed download: write to a file that is installed only on
/// success. [`rustgis_data::progress::check`] is looked at before each chunk of 64 KiB, so Cancel
/// stops it within one read; a stop is an error naming [`CANCELLED_READ`].
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_into(
    url: &str,
    cap: u64,
    timeout: std::time::Duration,
    ceiling: crate::address::Reach,
    out: &mut dyn std::io::Write,
) -> Result<u64, String> {
    /// Counts what goes through to `out`.
    struct Counted<'a> {
        out: &'a mut dyn std::io::Write,
        written: u64,
    }
    impl std::io::Write for Counted<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let n = self.out.write(buf)?;
            self.written = self.written.saturating_add(n as u64);
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.out.flush()
        }
    }
    let ceiling = ceiling.narrow(ceiling_for(url));
    crate::address::check_reach(url, ceiling)?;
    let agent = if ceiling == crate::address::Reach::Public { native::public_agent(timeout) } else { native::download_agent(timeout) };
    let mut counted = Counted { out, written: 0 };
    native::fetch_answer_into(&agent, &download_address(url, MAX_DOWNLOAD), ceiling, &mut native::Sink { out: &mut counted, cap })
        .map_err(|f| f.coded_text())?;
    Ok(counted.written)
}

/// Like [`download_blocking`], keeping the final post-redirect [`crate::address::Origin`] and
/// observed reach with the bytes: a caller that reads links in the answer resolves them against
/// where it really came from, not the address it asked for.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_blocking_fetched(url: &str) -> Result<Fetched, String> {
    download_blocking_with_origin(url).map_err(large_file_hint)
}

/// Like [`download_blocking_within`], connecting only to internet addresses: a name, or a
/// redirect to one, that resolves to this computer or the local network is refused when it is
/// resolved, so it can't be used to reach there (as a plugin's fetch mustn't).
#[cfg(not(target_arch = "wasm32"))]
pub fn download_public_within(url: &str, max: usize, timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    download_public_omitting_within(url, max, timeout, &[])
}

/// Like [`download_public_within`], with expected HTTP statuses omitted from failure diagnostics.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_public_omitting_within(
    url: &str,
    max: usize,
    timeout: std::time::Duration,
    omit: &'static [u16],
) -> Result<Vec<u8>, String> {
    download_blocking_with_origin_within(url, max, timeout, omit, crate::address::Reach::Public).map(|f| f.bytes)
}

/// Reads an address's first byte, connecting only to internet addresses (as
/// [`download_public_within`]), telling what is known of a failure: whether and how a server
/// serves a file, without reading it ([`crate::s3::public_region`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_blocking(url: &str) -> Result<(), Failure> {
    crate::address::check_reach(url, crate::address::Reach::Public).map_err(|e| Failure::new(url, e))?;
    native::get_detailed_reaching(&native::public_agent(BLOCKING_TIMEOUT), &format!("{url}{RANGE}0-0"), crate::address::Reach::Public, &[])
        .map(|_| ())
}

/// The content types a POST may send (#3885): what web APIs take a request body as, and what a
/// browser sends with no more than CORS already allows for these.
pub const POST_TYPES: [&str; 4] = ["application/json", "application/xml", "text/xml", "application/x-www-form-urlencoded"];

/// What a POST sends and how much of its answer is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Post {
    pub body: String,
    /// One of [`POST_TYPES`].
    pub content_type: &'static str,
    /// The most of the answer read: a larger one is refused.
    pub max: usize,
}

impl Post {
    /// A JSON document, its answer read within [`MAX_BYTES`].
    pub fn json(body: String) -> Post {
        Post { body, content_type: POST_TYPES[0], max: MAX_BYTES }
    }

    /// The `Accept` header: JSON for a JSON request, as before, any type for the others.
    pub fn accept(&self) -> &'static str {
        if self.content_type == POST_TYPES[0] { POST_TYPES[0] } else { "*/*" }
    }
}

/// How a request body is POSTed and its answer read (the browser's `fetch`): the address, its
/// network reach ceiling, what to send and what to call once, as [`set_poster`] installs it.
pub type Poster = Box<dyn Fn(String, crate::address::Reach, Post, FetchedDone) + Send + Sync>;

fn poster() -> &'static Mutex<Option<Arc<Poster>>> {
    static P: OnceLock<Mutex<Option<Arc<Poster>>>> = OnceLock::new();
    P.get_or_init(Mutex::default)
}

/// Replaces how request bodies are POSTed (the browser's `fetch`). `done` must be called once,
/// with at most the [`Post::max`] bytes of the answer, and an error status as `HTTP <status>`.
pub fn set_poster(f: impl Fn(String, crate::address::Reach, Post, Done) + Send + Sync + 'static) {
    set_poster_with_origin(move |url, ceiling, post, done| {
        let origin = crate::address::Origin::named(&url).narrow_reach(ceiling);
        f(url, ceiling, post, Box::new(move |r| done(r.map(|bytes| Fetched { validators: Default::default(), bytes, origin }))));
    });
}

/// Installs a POST transport that reports its effective origin and observed reach.
pub fn set_poster_with_origin(f: impl Fn(String, crate::address::Reach, Post, FetchedDone) + Send + Sync + 'static) {
    *poster().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Box::new(f)));
}

/// POSTs a JSON document to `url` (for a service that takes its request as one, the NLDI's
/// flowtrace) and hands over the answer, off the frame (a thread natively, the browser's fetch
/// on the web), counted as a fetch under way. Redirects aren't followed.
pub fn post_json(url: &str, body: String, done: Done) {
    post_json_with_origin(url, body, true, Box::new(move |r| done(r.map(|f| f.bytes))));
}

/// Like [`post_json`], to an address the user named, which may be on their own network.
pub fn post_json_named(url: &str, body: String, done: Done) {
    post_json_with_origin(url, body, false, Box::new(move |r| done(r.map(|f| f.bytes))));
}

/// POSTs with transport provenance; document-supplied addresses retain public-only reach.
pub fn post_json_with_origin(url: &str, body: String, public: bool, done: FetchedDone) {
    post_with_origin(url, Post::json(body), public, done);
}

/// Like [`post_json_with_origin`], sending `post`'s body as its content type.
pub fn post_with_origin(url: &str, post: Post, public: bool, done: FetchedDone) {
    let ceiling = if public { crate::address::Reach::Public } else { ceiling_for(url) };
    if let Err(e) = crate::address::check_reach(url, ceiling) {
        done(Err(e));
        return;
    }
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    let key = url.to_string();
    let done: FetchedDone = Box::new(move |r| {
        done(crate::logins::check(&key).map_err(str::to_string).and(r).and_then(|f| {
            crate::address::check_reach(f.origin.url(), ceiling)?;
            if !f.origin.reach().within(ceiling) {
                return Err("the fetched answer exceeds its request's network reach".into());
            }
            Ok(f)
        }));
        finished();
    });
    let p = poster().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match p {
        Some(p) => p(url.to_string(), ceiling, post, done),
        None => native::post_fetched(url.to_string(), post, ceiling, done),
    }
}

/// Like [`post_with_origin`], waiting for the answer at most `timeout`, to the internet only
/// unless not `public` (an address the user named, or a test's server on this computer).
#[cfg(not(target_arch = "wasm32"))]
pub fn post_blocking_within(url: &str, post: &Post, timeout: std::time::Duration, public: bool) -> Result<Vec<u8>, String> {
    let ceiling = if public { crate::address::Reach::Public } else { ceiling_for(url) };
    crate::address::check_reach(url, ceiling)?;
    let agent = if ceiling == crate::address::Reach::Public { native::public_agent(timeout) } else { native::download_agent(timeout) };
    native::post_fetched_with(&agent, url, post, ceiling).map(|f| f.bytes)
}

/// Like [`post_json`], waiting for the answer (at most [`BLOCKING_TIMEOUT`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn post_json_blocking(url: &str, body: &str) -> Result<Vec<u8>, String> {
    crate::address::check_reach(url, crate::address::Reach::Public)?;
    native::post_reached_with(&native::public_agent(BLOCKING_TIMEOUT), url, body, crate::address::Reach::Public)
}

/// Like [`post_json_blocking`], to an address the user named: it may be on their own network, as
/// a download from one is ([`download_blocking`]). Not for addresses a document pointed to. Keeps
/// the transport-observed provenance with the bytes.
#[cfg(not(target_arch = "wasm32"))]
pub fn post_json_named_blocking_with_origin(url: &str, body: &str) -> Result<Fetched, String> {
    let ceiling = ceiling_for(url);
    crate::address::check_reach(url, ceiling)?;
    let agent = if ceiling == crate::address::Reach::Public {
        native::public_agent(BLOCKING_TIMEOUT)
    } else {
        native::download_agent(BLOCKING_TIMEOUT)
    };
    native::post_fetched_with(&agent, url, &Post::json(body.to_string()), ceiling)
}

/// What [`post_named_blocking`] sends.
#[cfg(not(target_arch = "wasm32"))]
pub enum Body<'a> {
    /// A JSON document.
    Json(&'a str),
    /// The file at `path` as the multipart form field `field`, under the file name `name`.
    File { field: &'a str, name: &'a str, path: &'a std::path::Path },
}

/// What [`post_named_blocking`] got back: the answer (at most [`MAX_BYTES`]), and for a file the
/// SHA-256 of the bytes sent.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct Posted {
    pub bytes: Vec<u8>,
    pub sha256: Option<[u8; 32]>,
}

/// POSTs `body` to `url`, an address the user named (it may be on their own network, as with
/// [`post_json_named_blocking_with_origin`]), waiting at most `timeout`. A file goes a piece at a
/// time with its `Content-Length` set up front, so it is never held whole: its SHA-256 is computed
/// as it goes, each piece counts towards the run's progress, and the run's Cancel
/// ([`rustgis_data::progress`]) stops it between pieces; a write the server takes nothing of for a
/// minute ends it, and so does an answer whose body takes more than a minute after its head. A
/// login bound to `url` is sent only to its connection's origin, and a redirect isn't followed. An
/// error status keeps the start of the server's answer (`http status: 422: …`), unless the answer
/// repeats what the request carried.
#[cfg(not(target_arch = "wasm32"))]
pub fn post_named_blocking(url: &str, body: Body<'_>, timeout: std::time::Duration) -> Result<Posted, String> {
    let ceiling = ceiling_for(url);
    crate::address::check_reach(url, ceiling)?;
    let agent = if ceiling == crate::address::Reach::Public { native::public_agent(timeout) } else { native::download_agent(timeout) };
    native::post_body_with(&agent, url, body, ceiling)
}

/// What a `HEAD` request says of a file before any of it is read: the length of its TIFF header
/// that a server making GeoTIFFs on request announces (`X-TIFF-Header-Length`, Vantor's Transform
/// API), so a cloud-optimised GeoTIFF's header comes in one range read; its type; and whether
/// the server says it answers byte ranges (`Accept-Ranges: bytes`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub tiff_header_length: Option<u64>,
    pub content_type: Option<String>,
    pub accepts_ranges: bool,
}

/// Whether an `Accept-Ranges` value says byte ranges are answered.
pub fn accepts_byte_ranges(value: &str) -> bool {
    value.split(',').any(|unit| unit.trim().eq_ignore_ascii_case("bytes"))
}

/// Called once with what a `HEAD` request said.
pub type HeadDone = Box<dyn FnOnce(Result<Head, String>) + Send>;
/// How a `HEAD` request is made (the browser's `fetch`), as [`set_header`] installs it.
pub type Header = Box<dyn Fn(String, crate::address::Reach, HeadDone) + Send + Sync>;

fn header() -> &'static Mutex<Option<Arc<Header>>> {
    static H: OnceLock<Mutex<Option<Arc<Header>>>> = OnceLock::new();
    H.get_or_init(Mutex::default)
}

/// Replaces how `HEAD` requests are made (the browser's `fetch`, which sees
/// `X-TIFF-Header-Length` only when the server exposes it to pages). `done` must be called once,
/// an error status as `HTTP <status>`.
pub fn set_header(f: impl Fn(String, crate::address::Reach, HeadDone) + Send + Sync + 'static) {
    *header().lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(Box::new(f)));
}

/// An `X-TIFF-Header-Length` value: a length in bytes, none when it isn't one.
pub fn tiff_header_length(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok().filter(|n| *n > 0)
}

/// Asks for `url`'s headers (`HEAD`), off the frame (a thread natively, the browser's fetch on
/// the web), counted as a fetch under way. A request signed for S3 isn't made (its signature is
/// for a GET): it answers with nothing known.
pub fn head(url: &str, done: HeadDone) {
    head_with_ceiling(url, ceiling_for(url), done);
}

/// Keeps a multi-request reader's original ceiling, narrowed by current restrictions.
pub(crate) fn head_with_ceiling(url: &str, ceiling: crate::address::Reach, done: HeadDone) {
    if let Err(e) = check_current() {
        done(Err(e));
        return;
    }
    let ceiling = ceiling.narrow(ceiling_for(url));
    let still = current_still();
    let done: HeadDone = Box::new(move |r| with_optional_still(still, || done(r)));
    if let Err(e) = crate::address::check_reach(url, ceiling) {
        done(Err(e));
        return;
    }
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    let key = url.to_string();
    let done: HeadDone = Box::new(move |r| {
        done(crate::logins::check(&key).map_err(str::to_string).and(r));
        finished();
    });
    let h = header().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match h {
        Some(h) => h(url.to_string(), ceiling, done),
        None => native::head(url.to_string(), ceiling, done),
    }
}

/// Resolves a GET's destination and S3 headers for both native and browser transports.
/// A validated explicit service login takes precedence over an implicit endpoint signer.
/// Its credential is still applied separately at send time, so revocation cannot fall back
/// to anonymous access or ambient S3 credentials.
pub fn prepare_get(url: &str) -> Result<crate::s3::Prepared, String> {
    crate::logins::check(url).map_err(str::to_string)?;
    // A login is never bound to an anonymous address (`login_address::bind` takes only a web
    // address), so a bound one is never anonymous.
    if rustgis_data::login_address::is_wrapper(url) {
        return Ok(crate::s3::Prepared {
            url: crate::logins::inner(url).to_string(),
            headers: Vec::new(),
            signed: false,
            anonymous: false,
        });
    }
    crate::s3::prepare(url)
}

/// Fetches one uncached test tile with the tile byte limit and browser stall timeout.
/// The address can be local when entered by the user, like other connection tests. Its final
/// address after redirects comes with the bytes.
pub fn fetch_tile_sample(url: &str, done: FetchedDone) {
    if let Err(e) = crate::address::check_reach(url, ceiling_for(url)) {
        done(Err(e));
        return;
    }
    let sample = format!("{TILE_SAMPLE}{url}");
    let ceiling = ceiling_for(&sample);
    fetch_reached(sample, ceiling, done, &[404]);
}

/// Fetches an address's bytes, uncached (through the browser's fetcher, or the worker threads).
/// A status in `omit` is an expected answer: its failure isn't recorded, only noted once per
/// server (a tile past a map's edge).
pub(crate) fn fetch_bytes(url: String, done: Done, omit: &'static [u16]) {
    let ceiling = ceiling_for(&url);
    fetch_reached(url, ceiling, Box::new(move |r| done(r.map(|f| f.bytes))), omit);
}

fn is_web_target(target: &str) -> bool {
    let inner = crate::logins::inner(crate::s3::split_anonymous(target).0);
    inner.contains("://") && !crate::mbtiles::is_tile(inner) && !inner.starts_with("mbtiles:")
}

/// Carries destination policy into the transport and returns provenance with the bytes.
fn fetch_reached(url: String, ceiling: crate::address::Reach, done: FetchedDone, omit: &'static [u16]) {
    fetch_reached_caused(url, ceiling, Box::new(move |r| done(r.map_err(|(e, _)| e))), omit);
}

/// [`fetch_reached`], keeping a failure's network cause where the native transport knows it. An
/// installed fetcher's failures, and this policy's own refusals, have none.
fn fetch_reached_caused(url: String, ceiling: crate::address::Reach, done: CausedDone, omit: &'static [u16]) {
    if let Err(e) = check_current() {
        done(Err((e, None)));
        return;
    }
    let ceiling = ceiling.narrow(ceiling_for(&url));
    let still = current_still();
    let done: CausedDone = Box::new(move |r| with_optional_still(still, || done(r)));
    let target = resource_of(&url);
    if let Err(e) = crate::logins::check(target) {
        done(Err((e.to_string(), None)));
        return;
    }
    if ceiling == crate::address::Reach::Public
        && is_web_target(target)
        && let Err(e) = crate::address::check_reach(target, ceiling)
    {
        done(Err((e, None)));
        return;
    }
    let key = url.clone();
    let done: CausedDone = Box::new(move |r| done(crate::logins::check(resource_of(&key)).map_err(|e| (e.to_string(), None)).and(r)));
    let f = fetcher().lock().unwrap_or_else(|e| e.into_inner()).clone();
    match f {
        Some(f) => f(url, ceiling, Box::new(move |r| done(r.map_err(|e| (e, None)))), omit),
        None => native::fetch_reached(url, ceiling, done, omit),
    }
}

/// Like [`fetch_bytes`], counted as a fetch under way (so exports [`wait`] for it) and drawing
/// again when it lands: for what the map needs before it can ask for tiles (a PMTiles header).
pub(crate) fn fetch_counted(url: String, done: Done) {
    let ceiling = ceiling_for(&url);
    fetch_counted_with_ceiling(url, ceiling, done);
}

/// Counts a range read while retaining its reader's starting network ceiling.
pub(crate) fn fetch_counted_with_ceiling(url: String, ceiling: crate::address::Reach, done: Done) {
    fetch_counted_fetched(url, ceiling, Box::new(move |r| done(r.map(|f| f.bytes))));
}

pub(crate) fn fetch_counted_fetched(url: String, ceiling: crate::address::Reach, done: FetchedDone) {
    fetch_counted_caused(url, ceiling, Box::new(move |r| done(r.map_err(|(e, _)| e))));
}

/// [`fetch_counted_fetched`], keeping a failure's network cause ([`Caused`]).
pub(crate) fn fetch_counted_caused(url: String, ceiling: crate::address::Reach, done: CausedDone) {
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    fetch_reached_caused(
        url,
        ceiling,
        Box::new(move |r| {
            done(r);
            finished();
        }),
        &[],
    );
}

/// Reads a tile of a local MBTiles file on the fetch workers (counted already, as a tile).
pub(crate) fn fetch_worker(url: String, done: Done) {
    native::fetch(url, done, &[]);
}

/// Reads a range of a local file (`<path>#rustgis-range=a-b`) on the fetch workers, counted like
/// [`fetch_counted`]; never through an installed fetcher, which only knows web addresses.
pub(crate) fn fetch_local(url: String, done: Done) {
    IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    native::fetch_local(
        url,
        Box::new(move |r| {
            done(r);
            finished();
        }),
    );
}

/// Work the map waits for that runs off the fetch workers (an MBTiles file's metadata, read on a
/// thread of its own), counted in [`in_flight`] from [`Counted::start`] until dropped, as a fetch
/// is: an export waiting for the map's tiles waits for it too. However it ends (answered, unwound
/// by a panic, or its thread never started), the drop draws again and the count goes down once.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Counted(());

#[cfg(not(target_arch = "wasm32"))]
impl Counted {
    pub(crate) fn start() -> Self {
        IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Counted {
    fn drop(&mut self) {
        finished();
    }
}

/// Something the map draws from arrived outside the cache (a PMTiles archive's header): draw
/// again.
pub(crate) fn notify() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    let w = waker().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(w) = w {
        w();
    }
}

/// A fetch is over: the map can draw again.
fn finished() {
    // The generation first: whoever sees the fetch done sees what it brought.
    GENERATION.fetch_add(1, Ordering::Relaxed);
    IN_FLIGHT.fetch_sub(1, Ordering::Release);
    let w = waker().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(w) = w {
        w();
    }
}

/// Stores an explicitly fetched answer; composed answers use their inherited ceiling.
#[cfg(test)]
fn store(url: &str, entry: Entry) {
    store_from(url, entry, crate::address::Reach::Local);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod auto_refresh_tests {
    use super::*;

    fn ready() -> Entry {
        Entry::Ready(Arc::new(Payload::Json(serde_json::Value::Null)), 1, None)
    }

    #[test]
    fn auto_refresh_forgets_warped_and_bound_overlays_and_keeps_a_servers_wait() {
        let _turn = turn();
        clear();
        let warped = "https://w.example/wms?BBOX=1,2,3,4#rustgis-warp=3/1/2;crs=2056";
        let picture = "https://w.example/wms?BBOX=5,6,7,8";
        let bound_tile = "https://b.example/3/1/2.png";
        let busy = "https://r.example/3/1/2.png";
        let broken = "https://r.example/3/1/3.png";
        for url in [warped, picture, bound_tile] {
            store(url, ready());
        }
        store(busy, Entry::Failed("http status: 429 (retry after 3600 s)".into(), Instant::now()));
        store(broken, Entry::Failed("http status: 500".into(), Instant::now()));
        let bound =
            rustgis_data::login_address::bind("0123456789abcdef", "https://b.example", "https://b.example/{z}/{x}/{y}.png").unwrap();
        forget_matching(&[
            "https://w.example/wms?BBOX={bbox-epsg-2056}#rustgis-warp={z}/{x}/{y};crs=2056",
            &bound,
            "https://r.example/{z}/{x}/{y}.png",
        ]);
        let kept: Vec<&str> = [warped, picture, bound_tile, busy, broken].into_iter().filter(|u| lock().slots.contains_key(*u)).collect();
        assert_eq!(kept, [busy], "only the address a server said to wait for is kept");
        clear();
    }

    #[test]
    fn auto_refresh_forgets_what_renderers_ask_for_and_keeps_other_addresses() {
        let _turn = turn();
        clear();
        let wms = "https://m.example/wms?REQUEST=GetMap&LAYERS=a&CRS=EPSG:3857";
        // The one picture of the view, with its own size, a HiDPI resolution and another system.
        let single = format!("{wms}&BBOX=1,2,3,4&WIDTH=800&HEIGHT=600&DPI=192&FORMAT_OPTIONS=dpi:181");
        let projected = "https://m.example/wms?REQUEST=GetMap&LAYERS=a&CRS=EPSG:2056&BBOX=1,2,3,4&WIDTH=800&HEIGHT=600";
        let cog = "https://c.example/a.tif";
        let switched = "https://s.example/a/b/0/0/0.png";
        let other_layer = "https://m.example/wms?REQUEST=GetMap&LAYERS=base&CRS=EPSG:3857&BBOX=1,2,3,4&WIDTH=256&HEIGHT=256";
        let deeper = "https://s.example/a/b/base/0/0/0.png";
        let trailing = "https://e.example/wms?LAYERS=e&BBOX=1,2,3,4&DPI=192";
        let radar = "https://q.example/tile?id=radar_3_1_2";
        let base_id = "https://q.example/tile?id=base_3_1_2";
        // The same service at a time of its own: another address, which a basemap may read.
        let historical = format!("{wms}&BBOX=1,2,3,4&WIDTH=256&HEIGHT=256&TIME=2020-01-01");
        let all = [single.as_str(), projected, cog, switched, trailing, radar, other_layer, deeper, base_id, historical.as_str()];
        for url in all {
            store(url, ready());
        }
        forget_matching(&[
            &format!("{wms}&BBOX={{bbox-epsg-3857}}&WIDTH=256&HEIGHT=256"),
            "https://c.example/a.tif#bands=1",
            "https://q.example/tile?id=radar_{z}_{x}_{y}",
            // A trailing `&`, which a request leaves out, asks for nothing.
            "https://e.example/wms?LAYERS=e&BBOX={bbox-epsg-3857}&",
            "https://s.example/{switch:a/b,c}/{z}/{x}/{y}.png",
        ]);
        let kept: Vec<&str> = all.into_iter().filter(|u| lock().slots.contains_key(*u)).collect();
        assert_eq!(kept, [other_layer, deeper, base_id, historical.as_str()]);
        clear();
    }

    #[test]
    fn auto_refresh_leaves_a_file_alone_while_its_server_says_to_wait() {
        let _turn = turn();
        clear();
        let tile = |z: u8| format!("{}{z}/0/0@https://c.example/w.tif", crate::cog::SCHEME);
        let (read, busy) = (tile(1), tile(2));
        let other = "https://c.example/other.tif";
        store(&read, ready());
        store(&busy, Entry::Failed("http status: 429 (retry after 3600 s)".into(), Instant::now()));
        store(other, ready());
        forget_matching(&["https://c.example/w.tif#bands=1", other]);
        let slots = lock();
        assert!(slots.slots.contains_key(&busy), "the wait is kept, so the tile isn't asked for before its time");
        assert!(slots.slots.contains_key(&read), "nor is its file read again meanwhile");
        assert!(!slots.slots.contains_key(other), "another file is refreshed");
        drop(slots);
        // Once the time is up, the file is read again.
        assert!(expire_failure(&busy));
        forget_matching(&["https://c.example/w.tif#bands=1"]);
        assert!(![&read, &busy].iter().any(|k| lock().slots.contains_key(k.as_str())));
        clear();
    }

    #[test]
    fn auto_refresh_fills_placeholders_in_parameter_names() {
        let _turn = turn();
        clear();
        let asked = "https://q.example/name?tile1=2&z=3";
        let others = ["https://q.example/name?other1=2&z=3", "https://q.example/name?tile1=2&zoom=3"];
        for url in [asked, others[0], others[1]] {
            store(url, ready());
        }
        forget_matching(&["https://q.example/name?tile{x}={y}&z={z}"]);
        let kept: Vec<&str> = [asked, others[0], others[1]].into_iter().filter(|u| lock().slots.contains_key(*u)).collect();
        assert_eq!(kept, others);
        clear();
    }
}

/// Moves a cached failure past its original retry deadline without fetching or changing clocks.
#[cfg(test)]
pub(crate) fn expire_failure(url: &str) -> bool {
    let mut c = lock();
    let Some(slot) = c.slots.get_mut(url) else { return false };
    let Entry::Failed(error, at) = &mut slot.entry else { return false };
    *at = Instant::now() - retry_wait(error, RETRY) - Duration::from_secs(1);
    true
}

/// Composed cache entries retain the ceiling their constituent requests used.
fn store_from(url: &str, entry: Entry, ceiling: crate::address::Reach) {
    if login_gone(url) {
        return;
    }
    let mut c = lock();
    keep_for(&mut c, url, entry, ceiling);
}

/// Whether the login `url` was fetched with is gone, in which case nothing of it is kept.
fn login_gone(url: &str) -> bool {
    if crate::logins::check(resource_of(url)).is_ok() {
        return false;
    }
    let mut c = lock();
    if let Some(slot) = c.slots.remove(url) {
        c.bytes = c.bytes.saturating_sub(slot.bytes());
    }
    true
}

/// Keeps a transport completion under the ceiling of its still-pending slot.
#[cfg(test)]
fn keep(c: &mut Cache, url: &str, entry: Entry) {
    let ceiling = c.slots.get(url).map_or(crate::address::Reach::Local, |s| s.ceiling);
    keep_for(c, url, entry, ceiling);
}

/// Replaces one reach's outcome without evicting the other's completed answer or retry time.
fn keep_for(c: &mut Cache, url: &str, entry: Entry, ceiling: crate::address::Reach) {
    let old = c.slots.remove(url);
    let asked = old.as_ref().map_or_else(Instant::now, |s| s.asked);
    // The caller already holds the archive epoch lock when publishing a transport answer.
    // Preserve its slot's revision without recursively acquiring that lock here.
    let epoch = old.as_ref().map_or(0, |s| s.epoch);
    let other = old.and_then(|slot| {
        c.bytes = c.bytes.saturating_sub(slot.bytes());
        if slot.ceiling != ceiling && !matches!(slot.entry, Entry::Pending) { Some((slot.ceiling, slot.entry)) } else { slot.other }
    });
    let slot = Slot { entry, ceiling, other, used: c.tick, asked, epoch };
    c.bytes += slot.bytes();
    c.slots.insert(url.to_string(), slot);
    if c.bytes > BUDGET {
        evict(c);
    }
}

/// Dropping a fetch leaves any completed result for the other reach available.
fn forget_pending(c: &mut Cache, url: &str) {
    if !matches!(c.slots.get(url), Some(Slot { entry: Entry::Pending, .. })) {
        return;
    }
    if let Some(mut slot) = c.slots.remove(url)
        && let Some((reach, entry)) = slot.other.take()
    {
        slot.entry = entry;
        slot.ceiling = reach;
        c.slots.insert(url.to_string(), slot);
    }
}

/// Drops the least recently used entries until the cache is at three quarters of its budget.
fn evict(c: &mut Cache) {
    let mut ready: Vec<(u64, String, usize)> = c
        .slots
        .iter()
        .filter(|(_, s)| !matches!(s.entry, Entry::Pending) || s.other.is_some())
        .map(|(k, s)| (s.used, k.clone(), s.bytes()))
        .collect();
    ready.sort_unstable_by_key(|r| r.0);
    for (_, k, n) in ready {
        if c.bytes <= BUDGET / 4 * 3 {
            break;
        }
        if let Some(slot) = c.slots.get_mut(&k)
            && matches!(slot.entry, Entry::Pending)
        {
            slot.other = None;
        } else {
            c.slots.remove(&k);
        }
        c.bytes = c.bytes.saturating_sub(n);
    }
}

fn payload_bytes(p: &Payload) -> usize {
    match p {
        Payload::Image(pm) => pm.data().len(),
        // A list of its own takes some 16 bytes more than what is in it: a multipoint has one for
        // each point.
        Payload::Vector(t) => {
            let text = |v: &crate::mvt::Value| if let crate::mvt::Value::String(s) = v { s.len() } else { 0 };
            let feature = |f: &crate::mvt::Feature| {
                std::mem::size_of_val(f)
                    + f.geometry.iter().map(|g| std::mem::size_of_val(g) + std::mem::size_of_val(g.as_slice()) + 16).sum::<usize>()
                    + f.props.iter().map(|p| std::mem::size_of_val(p) + p.0.len() + text(&p.1)).sum::<usize>()
            };
            t.layers.iter().map(|l| std::mem::size_of_val(l) + l.name.len() + l.features.iter().map(feature).sum::<usize>()).sum()
        }
        Payload::Json(_) => 64 << 10,
        Payload::Empty => 64,
    }
}

/// What an image fetch whose answer is in no picture format fails with first (then why).
pub const NOT_A_PICTURE: &str = "not a picture";

/// Decodes fetched bytes.
pub fn decode(bytes: &[u8], want: Want) -> Result<Payload, String> {
    if bytes.is_empty() {
        return Ok(Payload::Empty);
    }
    if bytes.len() > MAX_BYTES {
        return Err(format!("{} bytes is too large for a tile", bytes.len()));
    }
    match want {
        // An answer in no picture format (a WMS exception document) is said as such, so it is
        // told from a failed fetch and from a picture that couldn't be read (one too large).
        Want::Image => decode_image(bytes)
            .map(Payload::Image)
            .map_err(|e| if bytes.starts_with(RAW) || image::guess_format(bytes).is_ok() { e } else { format!("{NOT_A_PICTURE}: {e}") }),
        Want::Vector => mvt::decode(bytes).map(Payload::Vector),
        Want::Json => serde_json::from_slice(bytes).map(Payload::Json).map_err(|e| format!("not JSON: {e}")),
    }
}

/// Starts a picture drawn by RustGIS itself (a COG's map tile) or decoded by the browser (see
/// [`set_image_decoder`]): its width and height (u32, little end first), then straight RGBA
/// pixels. No encoding, so no PNG encoder in the browser build.
pub const RAW: &[u8] = b"RUSTGIS-RGBA";

/// Decodes a PNG, JPEG or WebP picture into a premultiplied pixmap (at most 4096 pixels a side).
pub fn decode_image(bytes: &[u8]) -> Result<Pixmap, String> {
    if let Some(rest) = bytes.strip_prefix(RAW) {
        let dim = |at: usize| rest.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0);
        let (w, h) = (dim(0), dim(4));
        let mut data = rest.get(8..).unwrap_or_default().to_vec();
        if w == 0 || h == 0 || w > 4096 || h > 4096 || data.len() != (w as usize) * (h as usize) * 4 {
            return Err("a picture of the wrong size".into());
        }
        premultiply(&mut data);
        return Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h).ok_or("an empty picture")?)
            .ok_or_else(|| "a picture of the wrong size".into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(picture_limits());
    let img = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    let (w, h) = img.dimensions();
    let mut data = img.into_raw();
    premultiply(&mut data);
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h).ok_or("an empty picture")?).ok_or_else(|| "a picture of the wrong size".into())
}

/// What reading a tile picture may take: at most 4096 pixels a side and 96 MiB, for its header
/// ([`encoded_picture`]) as for its pixels ([`decode_image`]).
fn picture_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 << 20);
    limits
}

/// Straight RGBA to premultiplied, in place.
fn premultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a < 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
}

/// Reads at most `max` decoded bytes from a response body, refusing a larger one ("larger than
/// `max` bytes"): the wire bytes are bounded too, so a compressed answer can't expand past it. For
/// the sign-in answers of Copernicus Data Space and ArcGIS portals.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_bounded(mut body: ureq::Body, max: usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut buf = Vec::new();
    body.with_config().limit(max as u64 + 2).reader().take(max as u64 + 1).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    if buf.len() > max {
        return Err(format!("larger than {max} bytes"));
    }
    Ok(buf)
}

/// Builds a native agent with `config` whose DNS resolver rejects forbidden addresses (such as
/// link-local and cloud metadata endpoints) while still allowing loopback and local-network hosts.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn checked_local_agent(config: ureq::config::Config) -> ureq::Agent {
    native::checked_agent(config, ureq::unversioned::resolver::DefaultResolver::default(), false)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    //! Worker threads fetching with `ureq`, newest request first, a few at a time per server.
    //!
    //! A tile costs one or two round trips plus the server's own time (Esri's World Imagery
    //! Wayback answers every tile with a redirect first), and the connections stay open between
    //! tiles, so fetching is bound by latency: how many requests are under way at once. Each
    //! server gets up to [`crate::schedule::cap`] of them ([`PER_HOST`], OpenStreetMap's tile
    //! servers [`crate::schedule::PER_HOST_OSM`], each of CDSE's data servers
    //! [`crate::copernicus::PER_HOST`], the connections its quota gives a general account), and the
    //! workers share one agent, so a server never sees more open connections than that.

    use std::collections::HashMap;
    use std::sync::{Condvar, Mutex, OnceLock};

    use rustgis_data::diagnostics::fetch_reason::DOWNGRADE_REDIRECT;

    #[cfg(test)]
    use super::DoneDetailed;
    use super::{Capture, DROPPED, Done, Fetched, FetchedDone, MAX_BYTES};
    use crate::address::{Origin, Reach};
    use crate::failure::{Failure, Reason};

    /// A login-carrying redirect's refusal (`error`) without the destination, which may echo the
    /// login: the refusal's own words are kept, so a probe still reads it as a policy refusal
    /// ([`crate::address::is_refusal`]) rather than a passing network failure.
    pub(super) fn redirect_refused(error: &str) -> String {
        match crate::address::refusal_words(error) {
            Some(words) => format!("redirect destination is not allowed: {words}"),
            None => "redirect destination is not allowed".into(),
        }
    }

    /// Runs `work` on a thread of its own, handing it `done`. When the system refuses a thread,
    /// `done` hears `refused` (given why) instead, so the caller is answered either way.
    fn answer_on_own_thread<T: 'static>(
        done: Box<dyn FnOnce(T) + Send>,
        refused: impl FnOnce(String) -> T,
        work: impl FnOnce(Box<dyn FnOnce(T) + Send>) + Send + 'static,
    ) {
        let spawn = |work| std::thread::Builder::new().name("rustgis-request".into()).spawn(work).map(drop);
        answer_on_own_thread_with(spawn, done, refused, work);
    }

    /// [`answer_on_own_thread`], its thread started by `spawn`, which a test can make refuse.
    fn answer_on_own_thread_with<T: 'static>(
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
        done: Box<dyn FnOnce(T) + Send>,
        refused: impl FnOnce(String) -> T,
        work: impl FnOnce(Box<dyn FnOnce(T) + Send>) + Send + 'static,
    ) {
        let held = std::sync::Arc::new(Mutex::new(Some(done)));
        let given = held.clone();
        let spawned = spawn(Box::new(move || {
            let done = given.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(done) = done {
                work(done);
            }
        }));
        if let Err(e) = spawned {
            let done = held.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(done) = done {
                done(refused(format!("the system refused a thread for the request ({e})")));
            }
        }
    }

    /// A thread the system refuses for a request answers its `done` with the refusal, the request
    /// unsent.
    #[cfg(test)]
    #[test]
    fn a_refused_thread_answers_the_request_with_the_refusal() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let heard: std::sync::Arc<Mutex<Option<Result<(), String>>>> = std::sync::Arc::default();
        let (h, sent) = (heard.clone(), std::sync::Arc::new(AtomicBool::new(false)));
        let s = sent.clone();
        let done: Box<dyn FnOnce(Result<(), String>) + Send> = Box::new(move |r| *h.lock().unwrap() = Some(r));
        let refuse = |_| Err(std::io::Error::other("no threads left"));
        answer_on_own_thread_with(refuse, done, Err, move |_| s.store(true, Ordering::Relaxed));
        let heard = heard.lock().unwrap().take();
        assert!(heard.is_some_and(|r| r.is_err_and(|e| e.contains("no threads left"))));
        assert!(!sent.load(Ordering::Relaxed));
    }

    /// Fetches under way at once, over all servers: two servers at their cap.
    pub(super) const WORKERS: usize = 2 * PER_HOST;
    /// Fetches under way at once from one server.
    const PER_HOST: usize = crate::schedule::PER_HOST;
    /// Requests waiting beyond this many are dropped, oldest first: the view moved on.
    const QUEUE: usize = 512;

    use rustgis_data::open_guard::{Guard, with_guard};

    struct Jobs {
        /// Waiting, oldest first: the address, its server, callback, initiating owner, the statuses
        /// whose failures the caller expects, and the open guard of the run that asked (#4005).
        waiting: Vec<(String, String, super::CausedDone, Capture, &'static [u16], Option<super::Still>, Reach, Option<Guard>)>,
        /// Fetches under way, by server.
        active: HashMap<String, usize>,
    }

    struct Queue {
        jobs: Mutex<Jobs>,
        ready: Condvar,
    }

    fn queue() -> &'static Queue {
        static Q: OnceLock<Queue> = OnceLock::new();
        Q.get_or_init(|| {
            for i in 0..WORKERS {
                let spawned = std::thread::Builder::new().name(format!("rustgis-tiles-{i}")).spawn(work);
                if let Err(e) = spawned {
                    log::error!("could not start a tile fetcher: {e}");
                }
            }
            Queue { jobs: Mutex::new(Jobs { waiting: Vec::new(), active: HashMap::new() }), ready: Condvar::new() }
        })
    }

    /// The server an address is fetched from (`host[:port]`, lowercase), or `""` for a local
    /// read, which no server limits.
    pub(super) fn host(url: &str) -> String {
        let (url, _) = super::split_download_limit(url);
        if crate::mbtiles::is_tile(url) || url.starts_with(LOCAL) {
            return String::new();
        }
        let Some((_, rest)) = rustgis_data::login_address::reached(rustgis_data::s3_address::reached(url)).split_once("://") else {
            return String::new();
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        crate::schedule::server(rest.get(..end).unwrap_or(rest))
    }

    /// How many fetches may be under way at once from `host`: [`crate::schedule::cap`]'s, except
    /// that local reads (`""`) may take every worker here ([`WORKERS`]), whatever the browser's
    /// scheduler allows them ([`crate::schedule::LOCAL`]; today both are 32).
    pub(super) fn cap(host: &str) -> usize {
        if host.is_empty() { WORKERS } else { crate::schedule::cap(host) }
    }

    /// The newest waiting job whose server is below its cap.
    pub(super) fn pick(waiting: &[&str], active: &HashMap<String, usize>) -> Option<usize> {
        waiting.iter().rposition(|h| active.get(*h).copied().unwrap_or(0) < cap(h))
    }

    /// A local file's range, read on a worker.
    pub(super) fn fetch_local(url: String, done: Done) {
        fetch(format!("{LOCAL}{url}"), done, &[]);
    }

    /// Marks a queued job as a local file read.
    const LOCAL: &str = "local-file:";

    /// Queues an explicitly selected address, keeping the byte-only public callback stable.
    pub(super) fn fetch(url: String, done: Done, omit: &'static [u16]) {
        fetch_reached(url, Reach::Local, Box::new(move |r| done(r.map(|f| f.bytes).map_err(|(e, _)| e))), omit);
    }

    /// Keeps the destination ceiling with queued work; the web build requires its own fetcher.
    pub(super) fn fetch_reached(url: String, ceiling: Reach, done: super::CausedDone, omit: &'static [u16]) {
        let capture = Capture::current();
        let q = queue();
        let dropped = {
            let mut jobs = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let host = host(&url);
            jobs.waiting.push((url, host, done, capture, omit, super::current_still(), ceiling, rustgis_data::open_guard::current()));
            (jobs.waiting.len() > QUEUE).then(|| jobs.waiting.remove(0))
        };
        // Every worker may be waiting for a server at its cap, and only some can take this one.
        q.ready.notify_all();
        // Answered once the queue is unlocked: `done` takes the cache's lock and wakes the app.
        if let Some((_, _, done, _, _, _, _, _)) = dropped {
            done(Err((DROPPED.into(), None)));
        }
    }

    /// The settings every agent here starts from. An error status is answered, not failed (its
    /// headers and body say who refused), set here rather than on each request: a request's own
    /// settings would make the agent set up TLS again, reading the system's certificates.
    fn config_builder(timeout: std::time::Duration) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
        ureq::Agent::config_builder()
            .tls_config(rustgis_data::http::tls_config())
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .user_agent(USER_AGENT)
            // A proxy could resolve the target itself, past the checked resolver.
            .proxy(None)
            // Redirects are followed by `get`, which checks where each one leads.
            .max_redirects(0)
    }

    /// Workers share this agent's checked connections and bounded idle pool.
    pub(super) fn agent() -> ureq::Agent {
        agent_with(std::time::Duration::from_secs(30))
    }

    /// An agent of the workers' kind with `timeout` for a whole request.
    fn agent_with(timeout: std::time::Duration) -> ureq::Agent {
        let config = config_builder(timeout)
            // The workers share the agent: keep a connection open for each fetch a server
            // may have under way, so the next tile doesn't connect again.
            .max_idle_connections_per_host(PER_HOST)
            .max_idle_connections(WORKERS)
            .build();
        checked_agent(config, ureq::unversioned::resolver::DefaultResolver::default(), false)
    }

    /// The agent the workers share, and with it their open connections.
    fn shared_agent() -> &'static ureq::Agent {
        static A: OnceLock<ureq::Agent> = OnceLock::new();
        A.get_or_init(agent)
    }

    /// A range read of more than this many bytes is a big tile (a cloud-optimised GeoTIFF's are
    /// often 2 to 8 MB), which a slow server needs longer than a map tile's 30 seconds for.
    const LONG_RANGE: u64 = 1 << 20;

    /// The agent the workers read `url` with: the shared one, or for a range of more than
    /// [`LONG_RANGE`] bytes the one with [`super::LONG_READ`] to spend, as a window waits for it. A
    /// server that sends nothing is still given up on then (ureq 3 has no idle timeout). Each agent
    /// has its own connections, as `download_agent`'s do.
    pub(super) fn worker_agent(url: &str, ceiling: Reach) -> &'static ureq::Agent {
        static LONG: OnceLock<ureq::Agent> = OnceLock::new();
        static LONG_PUBLIC: OnceLock<ureq::Agent> = OnceLock::new();
        let long = super::split_range(url).1.is_some_and(|(a, b)| b.saturating_sub(a) >= LONG_RANGE);
        match (ceiling == Reach::Public, long) {
            (false, false) => shared_agent(),
            (true, false) => shared_public_agent(),
            (false, true) => LONG.get_or_init(|| agent_with(super::LONG_READ)),
            (true, true) => LONG_PUBLIC.get_or_init(|| public_agent(super::LONG_READ)),
        }
    }

    /// An agent for downloads, which may take minutes.
    pub(super) fn download_agent(timeout: std::time::Duration) -> ureq::Agent {
        checked_agent(config_builder(timeout).build(), ureq::unversioned::resolver::DefaultResolver::default(), false)
    }

    /// Applies the same IP boundary to every native connection, including a new lookup after
    /// DNS changes. Document requests keep their inherited public or local ceiling,
    /// and forbidden addresses never leave the resolver. Plugin/POST agents narrow
    /// this further to internet addresses only.
    #[derive(Debug)]
    struct CheckedResolver<R> {
        inner: R,
        public_only: bool,
    }

    impl<R: ureq::unversioned::resolver::Resolver> ureq::unversioned::resolver::Resolver for CheckedResolver<R> {
        /// Filters the exact socket addresses passed to the connector, without a second lookup.
        fn resolve(
            &self,
            uri: &ureq::http::Uri,
            config: &ureq::config::Config,
            timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
            let url = uri.to_string();
            crate::address::check(&url, None).map_err(|e| ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, e)))?;
            let ceiling = if self.public_only { Reach::Public } else { Reach::Local };
            let all = self.inner.resolve(uri, config, timeout)?;
            let mut kept = self.empty();
            for a in all.iter().filter(|a| crate::address::ip_reach(a.ip()).within(ceiling)) {
                kept.push(*a);
            }
            if let Some(first_reach) = kept.first().map(|a| crate::address::ip_reach(a.ip())) {
                // IPv4 first within each reach group: ureq only tries another address while
                // connecting, so a dual-stack host whose IPv6 connection opens and then stalls (a
                // path MTU black hole) would use the whole time limit without ever trying its IPv4
                // address (#5665). Keeping the first eligible address's reach group first preserves
                // ReachConnector's reach preference on mixed local/public answers.
                kept.sort_by_key(|a| (crate::address::ip_reach(a.ip()) != first_reach, !a.is_ipv4()));
            }
            if kept.is_empty() {
                let host = uri.host().unwrap_or_default();
                let msg =
                    format!("{host} resolves to this computer or the local network, or a forbidden address, which isn't fetched from here");
                return Err(ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg)));
            }
            Ok(kept)
        }
    }

    /// Resolver filtering retains explicit local fallback while removing forbidden peers.
    /// Public-document requests never receive local candidates. This fixture opens no sockets.
    #[cfg(test)]
    #[test]
    fn mixed_dns_destinations_keep_local_only_when_allowed() {
        use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
        #[derive(Debug)]
        struct Answer(bool);
        impl Resolver for Answer {
            fn resolve(
                &self,
                _: &ureq::http::Uri,
                _: &ureq::config::Config,
                _: ureq::unversioned::transport::NextTimeout,
            ) -> Result<ResolvedSocketAddrs, ureq::Error> {
                let mut all = self.empty();
                all.push("127.0.0.1:80".parse().unwrap());
                all.push("169.254.169.254:80".parse().unwrap());
                all.push("[64:ff9b::a9fe:a9fe]:80".parse().unwrap());
                if self.0 {
                    all.push("203.0.113.1:80".parse().unwrap());
                }
                Ok(all)
            }
        }
        let uri = "http://mixed-dns.example/".parse().unwrap();
        let config = config_builder(std::time::Duration::from_secs(1)).build();
        for mixed in [true, false] {
            for public_only in [true, false] {
                let result = CheckedResolver { inner: Answer(mixed), public_only }.resolve(&uri, &config, Default::default());
                if !mixed && public_only {
                    assert!(result.unwrap_err().to_string().contains("resolves to"));
                } else {
                    let kept = result.unwrap();
                    assert_eq!(kept.len(), if mixed && !public_only { 2 } else { 1 });
                    assert!(kept.iter().all(|a| crate::address::ip_reach(a.ip()) != Reach::Forbidden));
                    if public_only {
                        assert!(kept.iter().all(|a| crate::address::ip_reach(a.ip()) == Reach::Public));
                    }
                }
            }
        }
    }

    /// Dual-stack answers put IPv4 before IPv6 within each reach group, keeping the first
    /// eligible address's reach group first and preserving DNS order within each family (#5665).
    #[cfg(test)]
    #[test]
    fn resolver_orders_ipv4_before_ipv6_within_each_reach_group() {
        use std::net::IpAddr;
        use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
        #[derive(Debug)]
        struct Answer(&'static [&'static str]);
        impl Resolver for Answer {
            fn resolve(
                &self,
                _: &ureq::http::Uri,
                _: &ureq::config::Config,
                _: ureq::unversioned::transport::NextTimeout,
            ) -> Result<ResolvedSocketAddrs, ureq::Error> {
                let mut all = self.empty();
                for address in self.0 {
                    all.push(address.parse().unwrap());
                }
                Ok(all)
            }
        }
        let uri = "http://mixed-dns.example/".parse().unwrap();
        let config = config_builder(std::time::Duration::from_secs(1)).build();
        let cases: &[(&[&str], &[&str])] = &[
            (
                &["[2001:db8::1]:80", "203.0.113.1:80", "[2001:db8::2]:80", "203.0.113.2:80", "[::1]:80", "127.0.0.1:80"],
                &["203.0.113.1", "203.0.113.2", "2001:db8::1", "2001:db8::2", "127.0.0.1", "::1"],
            ),
            (&["[2001:db8::1]:80", "127.0.0.1:80", "203.0.113.1:80", "[::1]:80"], &["203.0.113.1", "2001:db8::1", "127.0.0.1", "::1"]),
            (&["[2001:db8::1]:80", "127.0.0.1:80"], &["2001:db8::1", "127.0.0.1"]),
            (&["[::1]:80", "203.0.113.1:80", "127.0.0.1:80"], &["127.0.0.1", "::1", "203.0.113.1"]),
        ];
        for (input, expected) in cases {
            let kept = CheckedResolver { inner: Answer(input), public_only: false }.resolve(&uri, &config, Default::default()).unwrap();
            let got: Vec<IpAddr> = kept.iter().map(|a| a.ip()).collect();
            let expected: Vec<IpAddr> = expected.iter().map(|a| a.parse().unwrap()).collect();
            assert_eq!(got, expected, "input={input:?}");
        }
    }

    thread_local! {
        static SENT_TO: std::cell::Cell<Option<Reach>> = const { std::cell::Cell::new(None) };
    }

    /// Reads the reach of this synchronous request, including a pooled connection. This is
    /// observed provenance, never an ambient permission; each agent has a fixed IP ceiling.
    fn connected<T>(f: impl FnOnce() -> Result<T, ureq::Error>) -> Result<(T, Reach), ureq::Error> {
        struct Restore(Option<Reach>);
        impl Drop for Restore {
            fn drop(&mut self) {
                SENT_TO.with(|r| r.set(self.0));
            }
        }
        let _restore = Restore(SENT_TO.with(|r| r.replace(None)));
        f().map(|v| (v, SENT_TO.with(|r| r.get()).unwrap_or(Reach::Public)))
    }

    #[derive(Debug, Default)]
    struct ReachConnector<C = ureq::unversioned::transport::DefaultConnector>(C);

    impl<C: ureq::unversioned::transport::Connector<(), Out = Box<dyn ureq::unversioned::transport::Transport>>>
        ureq::unversioned::transport::Connector<()> for ReachConnector<C>
    {
        type Out = Box<dyn ureq::unversioned::transport::Transport>;
        fn connect(
            &self,
            details: &ureq::unversioned::transport::ConnectionDetails,
            chained: Option<()>,
        ) -> Result<Option<Self::Out>, ureq::Error> {
            use ureq::unversioned::transport::time::Duration;
            let first = details.addrs.first().map_or(Reach::Public, |a| crate::address::ip_reach(a.ip()));
            let mixed = details.addrs.iter().any(|a| crate::address::ip_reach(a.ip()) != first);
            if !mixed {
                return Ok(self.0.connect(details, chained)?.map(|inner| Box::new(ReachedTransport { inner, reach: first }) as Self::Out));
            }
            // The transport API does not expose its peer. Try at most two homogeneous
            // groups under one deadline, so success identifies the actual reach without
            // losing an explicitly selected server's fallback or changing its TLS name.
            let other = if first == Reach::Public { Reach::Local } else { Reach::Public };
            let began = web_time::Instant::now();
            let mut last = None;
            for (index, reach) in [first, other].into_iter().enumerate() {
                let mut addrs = details.resolver.empty();
                for address in details.addrs.iter().filter(|a| crate::address::ip_reach(a.ip()) == reach) {
                    addrs.push(*address);
                }
                let mut attempt = connection_at(details, addrs);
                attempt.now = (details.current_time)();
                if !details.timeout.after.is_not_happening() {
                    let left = details.timeout.after.saturating_sub(began.elapsed());
                    if left.is_zero() {
                        return Err(ureq::Error::Timeout(details.timeout.reason));
                    }
                    attempt.timeout.after = Duration::Exact(left / (2 - index) as u32);
                }
                match self.0.connect(&attempt, chained) {
                    Ok(Some(inner)) => return Ok(Some(Box::new(ReachedTransport { inner, reach }) as Self::Out)),
                    Ok(None) => {}
                    Err(e) => last = Some(e),
                }
            }
            match last {
                Some(error) => Err(error),
                None => Ok(None),
            }
        }
    }

    /// Reuses URI, TLS, cancellation and resolver settings while narrowing socket candidates.
    fn connection_at<'a>(
        d: &ureq::unversioned::transport::ConnectionDetails<'a>,
        addrs: ureq::unversioned::resolver::ResolvedSocketAddrs,
    ) -> ureq::unversioned::transport::ConnectionDetails<'a> {
        ureq::unversioned::transport::ConnectionDetails {
            uri: d.uri,
            addrs,
            config: d.config,
            request_level: d.request_level,
            resolver: d.resolver,
            now: d.now,
            timeout: d.timeout,
            current_time: d.current_time.clone(),
            run_connector: d.run_connector.clone(),
            register_shutdown: d.register_shutdown.clone(),
        }
    }

    #[derive(Debug)]
    struct ReachedTransport {
        inner: Box<dyn ureq::unversioned::transport::Transport>,
        reach: Reach,
    }

    impl ureq::unversioned::transport::Transport for ReachedTransport {
        fn buffers(&mut self) -> &mut dyn ureq::unversioned::transport::Buffers {
            self.inner.buffers()
        }
        fn transmit_output(&mut self, amount: usize, timeout: ureq::unversioned::transport::NextTimeout) -> Result<(), ureq::Error> {
            self.inner.transmit_output(amount, timeout)?;
            SENT_TO.with(|r| r.set(Some(self.reach)));
            Ok(())
        }
        fn await_input(&mut self, timeout: ureq::unversioned::transport::NextTimeout) -> Result<bool, ureq::Error> {
            self.inner.await_input(timeout)
        }
        fn is_open(&mut self) -> bool {
            self.inner.is_open()
        }
        fn is_tls(&self) -> bool {
            self.inner.is_tls()
        }
    }

    /// Public-document requests cannot reuse an explicitly local connection from another pool.
    fn shared_public_agent() -> &'static ureq::Agent {
        static A: OnceLock<ureq::Agent> = OnceLock::new();
        A.get_or_init(|| public_agent(std::time::Duration::from_secs(30)))
    }

    /// Builds the ordinary and internet-only agents through one connection boundary. The
    /// supplied resolver also lets controlled fixtures exercise DNS changes without network DNS.
    pub(super) fn checked_agent(
        config: ureq::config::Config,
        resolver: impl ureq::unversioned::resolver::Resolver,
        public_only: bool,
    ) -> ureq::Agent {
        ureq::Agent::with_parts(
            config,
            ReachConnector::<ureq::unversioned::transport::DefaultConnector>::default(),
            CheckedResolver { inner: resolver, public_only },
        )
    }

    /// Keeps the normal DNS filtering and peer recording around a controlled test transport.
    #[cfg(test)]
    pub(super) fn fixture_transport_agent(
        connector: impl ureq::unversioned::transport::Connector<(), Out = Box<dyn ureq::unversioned::transport::Transport>>,
    ) -> ureq::Agent {
        ureq::Agent::with_parts(
            config_builder(std::time::Duration::from_secs(10)).build(),
            ReachConnector(connector),
            CheckedResolver { inner: ureq::unversioned::resolver::DefaultResolver::default(), public_only: false },
        )
    }

    #[cfg(test)]
    /// Exercises classified DNS and real HTTP while routing every connection to an owned listener.
    pub(super) fn fixture_agent(answer: std::net::SocketAddr, listener: std::net::SocketAddr, public_only: bool) -> ureq::Agent {
        fixture_answers(vec![answer], listener, public_only, false)
    }

    /// Mixed-DNS fixtures fail the synthetic public connection without opening a socket;
    /// all other fixture connections go only to the listener owned by the test.
    #[cfg(test)]
    fn fixture_answers(
        answers: Vec<std::net::SocketAddr>,
        listener: std::net::SocketAddr,
        public_only: bool,
        fail_public: bool,
    ) -> ureq::Agent {
        use ureq::unversioned::{
            resolver::Resolver,
            transport::{ConnectionDetails, Connector, DefaultConnector, Transport},
        };
        #[derive(Debug)]
        struct Dns(Vec<std::net::SocketAddr>);
        impl Resolver for Dns {
            fn resolve(
                &self,
                uri: &ureq::http::Uri,
                _: &ureq::config::Config,
                _: ureq::unversioned::transport::NextTimeout,
            ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
                let mut addresses = self.empty();
                let literal = uri.host().and_then(|h| h.parse::<std::net::IpAddr>().ok());
                if let Some(ip) = literal {
                    addresses.push(std::net::SocketAddr::new(ip, uri.port_u16().unwrap_or(80)));
                } else {
                    for answer in &self.0 {
                        addresses.push(*answer);
                    }
                }
                Ok(addresses)
            }
        }
        #[derive(Debug)]
        struct Route(std::net::SocketAddr, bool);
        impl Connector<()> for Route {
            type Out = Box<dyn Transport>;
            fn connect(&self, d: &ConnectionDetails, _: Option<()>) -> Result<Option<Self::Out>, ureq::Error> {
                if self.1 && d.addrs.first().is_some_and(|a| crate::address::ip_reach(a.ip()) == Reach::Public) {
                    return Err(std::io::Error::from(std::io::ErrorKind::ConnectionRefused).into());
                }
                let mut addrs = d.addrs.clone();
                for address in addrs.iter_mut() {
                    *address = self.0;
                }
                let fixture = connection_at(d, addrs);
                DefaultConnector::default().connect(&fixture, None)
            }
        }
        ureq::Agent::with_parts(
            config_builder(std::time::Duration::from_secs(2)).build(),
            ReachConnector(Route(listener, fail_public)),
            CheckedResolver { inner: Dns(answers), public_only },
        )
    }

    /// Actual requests exercise resolver filtering, connector fallback and retained provenance.
    #[cfg(test)]
    #[test]
    fn mixed_dns_destinations_preserve_explicit_local_fallback() {
        let _turn = super::turn();
        let base = super::tests::serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".into()]);
        let listener = base.strip_prefix("http://").unwrap().parse().unwrap();
        let answers = vec!["203.0.113.1:80".parse().unwrap(), "127.0.0.1:80".parse().unwrap()];
        let public = fixture_answers(answers.clone(), listener, true, true);
        assert!(fetch_answer(&public, "http://mixed-fixture.example/style.json", Reach::Public, false, &[]).is_err());
        let explicit = fixture_answers(answers, listener, false, true);
        let got = fetch_answer(&explicit, "http://mixed-fixture.example/style.json", Reach::Local, false, &[]).unwrap();
        assert_eq!(got.bytes, b"tile");
        assert_eq!(got.origin.reach, Reach::Local);
    }

    /// Putting IPv4 before IPv6 keeps the first DNS reach group first through ReachConnector.
    #[cfg(test)]
    #[test]
    fn mixed_dns_ipv4_preference_keeps_public_reach_first() {
        let _turn = super::turn();
        let base = super::tests::serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".into()]);
        let listener = base.strip_prefix("http://").unwrap().parse().unwrap();
        let answers = vec![
            "[2001:db8::1]:80".parse().unwrap(),
            "127.0.0.1:80".parse().unwrap(),
            "203.0.113.1:80".parse().unwrap(),
            "[::1]:80".parse().unwrap(),
        ];
        let explicit = fixture_answers(answers, listener, false, false);
        let got = fetch_answer(&explicit, "http://mixed-ipv4-first.example/style.json", Reach::Local, false, &[]).unwrap();
        assert_eq!(got.bytes, b"tile");
        assert_eq!(got.origin.reach, Reach::Public);
    }

    /// A public hop narrows both GET and HEAD before redirected local DNS can connect.
    #[cfg(test)]
    #[test]
    fn public_redirects_filter_the_next_hosts_dns() {
        let _turn = super::turn();
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let address = target.local_addr().unwrap();
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://redirect-local.example:{}/tile\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            address.port()
        );
        let first = super::tests::serve(vec![redirect.clone(), redirect]);
        let listener = first.strip_prefix("http://").unwrap().parse().unwrap();
        let selected = fixture_agent("203.0.113.1:80".parse().unwrap(), listener, false);
        let public = checked_agent(config_builder(std::time::Duration::from_secs(2)).build(), super::tests::LocalAnswer(address), true);
        let url = "http://first-public.example/style.json";
        assert!(
            fetch_answer_with_public(&selected, &public, url, Reach::Local, false, &[], None)
                .unwrap_err()
                .to_string()
                .contains("resolves to")
        );
        assert!(head_with_public(&selected, &public, url).unwrap_err().contains("resolves to"));
        assert_eq!(target.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    /// An internet-only agent with the same idle capacity as the tile workers' ordinary pool.
    pub(super) fn public_agent(timeout: std::time::Duration) -> ureq::Agent {
        let config = config_builder(timeout).max_idle_connections_per_host(PER_HOST).max_idle_connections(WORKERS).build();
        checked_agent(config, ureq::unversioned::resolver::DefaultResolver::default(), true)
    }

    /// Asks for an address's headers on a thread of its own.
    pub(super) fn head(url: String, ceiling: Reach, done: super::HeadDone) {
        use std::sync::atomic::Ordering::Relaxed;
        // Past this many under way, a file is read without asking (the usual first read), so
        // many addresses added at once never hold up as many threads and connections.
        const MAX_HEADS: usize = 8;
        static HEADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
        if HEADS.fetch_add(1, Relaxed) >= MAX_HEADS {
            HEADS.fetch_sub(1, Relaxed);
            done(Ok(super::Head::default()));
            return;
        }
        let capture = Capture::current();
        let still = super::current_still();
        // Refused a thread: the file is read without asking, as past the limit.
        let refused = |_| {
            HEADS.fetch_sub(1, Relaxed);
            Ok(super::Head::default())
        };
        answer_on_own_thread(done, refused, move |done| {
            super::with_optional_still(still, || {
                let _scope = capture.enter();
                let r = super::check_current()
                    .and_then(|_| head_reached_with_public(AGENT.get_or_init(agent), shared_public_agent(), &url, ceiling));
                HEADS.fetch_sub(1, Relaxed);
                done(r);
            })
        });
    }

    /// Asks for a caller-selected archive's headers, following up to 5 redirects, each checked
    /// as [`get`] checks them. Document-derived reads use the GET queue's inherited ceiling.
    #[cfg(test)]
    pub(super) fn head_with(agent: &ureq::Agent, url: &str) -> Result<super::Head, String> {
        head_with_public(agent, shared_public_agent(), url)
    }

    /// Uses a separate internet-only pool after a public hop; fixtures supply both pools.
    #[cfg(test)]
    fn head_with_public(agent: &ureq::Agent, public: &ureq::Agent, url: &str) -> Result<super::Head, String> {
        head_reached_with_public(agent, public, url, Reach::Local)
    }

    fn head_reached_with_public(agent: &ureq::Agent, public: &ureq::Agent, url: &str, initial: Reach) -> Result<super::Head, String> {
        let mut diagnostics = super::RequestDiagnostics::new(url, "HEAD");
        let mut carried_login = false;
        let answer = (|| -> Result<super::Head, Failure> {
            crate::logins::check(url).map_err(str::to_string)?;
            let prepared = crate::s3::prepare(crate::logins::inner(url))?;
            crate::address::check_reach(&prepared.url, initial)?;
            if prepared.signed {
                return Ok(super::Head::default());
            }
            let mut at = prepared.url.clone();
            let first_origin = crate::logins::origin(&at);
            let first_host = host(&at);
            let mut has_secret = false;
            let mut same_origin = true;
            let mut ceiling = initial;
            for redirects in 0..=5 {
                // The login goes to its own origin only: once a redirect leaves it, never again.
                let bound = crate::logins::inherit(url, &at);
                // An anonymous request carries no login (only an explicitly bound one applies).
                let login = if same_origin && !prepared.anonymous { crate::logins::apply(&bound)? } else { None };
                carried_login |= login.is_some();
                has_secret |= !address_secrets(&at).is_empty();
                let sending = if ceiling == Reach::Public { public } else { agent };
                let mut req = sending.head(login.as_ref().map_or(at.as_str(), |a| a.url.as_str()));
                if let Some((name, value)) = login.as_ref().and_then(|a| a.header.as_ref()) {
                    req = req.header(name.as_str(), value.as_str());
                }
                if redirects == 0 {
                    for (k, v) in &prepared.headers {
                        req = req.header(k.as_str(), v.as_str());
                    }
                }
                diagnostics.sending();
                super::check_current()?;
                let req = if sending.config().timeouts().global == agent.config().timeouts().global {
                    req
                } else {
                    req.config().timeout_global(agent.config().timeouts().global).build()
                };
                crate::logins::check(url).map_err(str::to_string)?;
                let shown = unanswered_url(redirects, carried_login || has_secret, &first_host, &at);
                let (resp, reached) = connected(|| req.call()).map_err(|e| unanswered(e, shown))?;
                ceiling = ceiling.narrow(reached);
                diagnostics.answered(resp.status().as_u16());
                let header = |k: &str| resp.headers().get(k).and_then(|v| v.to_str().ok());
                if resp.status().is_redirection() {
                    let next = crate::template::join(&at, header("location").ok_or("a redirect with no Location")?);
                    Origin { url: at.clone(), reach: ceiling }.check(&next)?;
                    if crate::address::is_https(&at) && !crate::address::is_https(&next) {
                        return Err(rustgis_data::diagnostics::message_with_address(&next, DOWNGRADE_REDIRECT).into());
                    }
                    same_origin &= crate::logins::origin(&next) == first_origin;
                    at = next;
                    continue;
                }
                if resp.status().as_u16() >= 400 {
                    // A server can echo credentials in retained headers, even after logout has
                    // removed their redaction patterns. Remember every hop, including before a
                    // cross-origin redirect: HEAD refusals keep only the status after any login hop.
                    if carried_login {
                        let status = resp.status().as_u16();
                        return Err(Failure::without_answer("", format!("http status: {status}"), Reason::Status(status)));
                    }
                    // Anonymous refusals retain the selected diagnostic headers.
                    let headers: Vec<(String, String)> = resp
                        .headers()
                        .iter()
                        .filter(|(k, _)| crate::failure::KEPT_HEADERS.contains(&k.as_str()))
                        .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                        .collect();
                    return Err(Failure::answered("", resp.status().as_u16(), &headers, &[]));
                }
                crate::logins::check(url).map_err(str::to_string)?;
                return Ok(super::Head {
                    tiff_header_length: header("x-tiff-header-length").and_then(super::tiff_header_length),
                    content_type: header("content-type").map(str::to_string),
                    accepts_ranges: header("accept-ranges").is_some_and(super::accepts_byte_ranges),
                });
            }
            Err("too many redirects".into())
        })();
        diagnostics
            .record(answer)
            .map_err(|failure| if carried_login { crate::logins::scrub_error(&failure.message) } else { failure.message })
    }

    /// POSTs a request body on a thread of its own.
    pub(super) fn post_fetched(url: String, post: super::Post, ceiling: Reach, done: FetchedDone) {
        let capture = Capture::current();
        let still = super::current_still();
        answer_on_own_thread(done, Err, move |done| {
            super::with_optional_still(still, || {
                let _scope = capture.enter();
                let timeout = std::time::Duration::from_secs(60);
                let agent = if ceiling == Reach::Public { public_agent(timeout) } else { download_agent(timeout) };
                done(super::check_current().and_then(|_| post_fetched_with(&agent, &url, &post, ceiling)));
            });
        });
    }

    /// POSTs a JSON document and reads the answer (at most [`MAX_BYTES`]); an error status is
    /// `http status: <status>`, and a redirect isn't followed.
    #[cfg(test)]
    pub(super) fn post_with(agent: &ureq::Agent, url: &str, body: &str) -> Result<Vec<u8>, String> {
        post_reached_with(agent, url, body, Reach::Local)
    }

    pub(super) fn post_reached_with(agent: &ureq::Agent, url: &str, body: &str, ceiling: Reach) -> Result<Vec<u8>, String> {
        post_fetched_with(agent, url, &super::Post::json(body.to_string()), ceiling).map(|f| f.bytes)
    }

    /// POSTs `post`'s body as its content type and reads the answer (at most [`super::Post::max`]).
    pub(super) fn post_fetched_with(agent: &ureq::Agent, url: &str, post: &super::Post, ceiling: Reach) -> Result<Fetched, String> {
        use std::io::Read;
        let mut diagnostics = super::RequestDiagnostics::new(url, "POST");
        let mut carried_login = false;
        let answer = (|| -> Result<Fetched, Failure> {
            crate::logins::check(url).map_err(str::to_string)?;
            let prepared = crate::s3::prepare(crate::logins::inner(url))?;
            crate::address::check_reach(&prepared.url, ceiling)?;
            if prepared.signed {
                return Err("S3 signed JSON POST requests are not supported.".into());
            }
            let bound = crate::logins::inherit(url, &prepared.url);
            let login = if prepared.anonymous { None } else { crate::logins::apply(&bound)? };
            carried_login = login.is_some();
            let target = login.as_ref().map_or(prepared.url.as_str(), |a| a.url.as_str());
            crate::address::check_reach(target, ceiling)?;
            let mut req = agent.post(target).header("Content-Type", post.content_type).header("Accept", post.accept());
            if let Some((name, value)) = login.as_ref().and_then(|a| a.header.as_ref()) {
                req = req.header(name.as_str(), value.as_str());
            }
            super::check_current()?;
            crate::logins::check(url).map_err(str::to_string)?;
            let (mut resp, reached) = connected(|| req.send(post.body.as_str())).map_err(|e| unanswered(e, Some(target)))?;
            let status = resp.status().as_u16();
            diagnostics.answered(status);
            if !(200..300).contains(&status) {
                return Err(Failure::without_answer(
                    "",
                    crate::failure::with_retry_after(format!("http status: {status}"), status, retry_after_header(&resp)),
                    Reason::Status(status),
                ));
            }
            let mut buf = Vec::new();
            resp.body_mut()
                .with_config()
                .limit(post.max as u64 + 2)
                .reader()
                .take(post.max as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|e| e.to_string())?;
            if buf.len() > post.max {
                return Err(format!("larger than {} bytes", post.max).into());
            }
            crate::logins::check(url).map_err(str::to_string)?;
            let origin = Origin { url: bound, reach: reached.narrow(ceiling) };
            Ok(Fetched { validators: Default::default(), bytes: buf, origin })
        })();
        diagnostics.record(answer).map_err(|failure| {
            failure.with_code(if carried_login { crate::logins::scrub_error(&failure.message) } else { failure.message.clone() })
        })
    }

    /// [`super::post_named_blocking`] with `agent`.
    pub(super) fn post_body_with(agent: &ureq::Agent, url: &str, body: super::Body<'_>, ceiling: Reach) -> Result<super::Posted, String> {
        use std::io::Read;
        let mut diagnostics = super::RequestDiagnostics::new(url, "POST");
        let mut carried_login = false;
        let answer = (|| -> Result<super::Posted, Failure> {
            crate::logins::check(url).map_err(str::to_string)?;
            let prepared = crate::s3::prepare(crate::logins::inner(url))?;
            crate::address::check_reach(&prepared.url, ceiling)?;
            if prepared.signed {
                return Err("S3 signed POST requests are not supported.".into());
            }
            let bound = crate::logins::inherit(url, &prepared.url);
            let login = if prepared.anonymous { None } else { crate::logins::apply(&bound)? };
            carried_login = login.is_some();
            let mut secrets = Vec::new();
            remember(&mut secrets, address_secrets(&prepared.url));
            if let Some(applied) = &login {
                remember(&mut secrets, applied_secrets(applied));
                if let Some((_, value)) = &applied.header {
                    remember(&mut secrets, header_secrets(value));
                }
            }
            let target = login.as_ref().map_or(prepared.url.as_str(), |a| a.url.as_str());
            crate::address::check_reach(target, ceiling)?;
            let mut req = agent.post(target).header("Accept", "application/json");
            if let Some((name, value)) = login.as_ref().and_then(|a| a.header.as_ref()) {
                req = req.header(name.as_str(), value.as_str());
            }
            super::check_current()?;
            crate::logins::check(url).map_err(str::to_string)?;
            let (mut resp, sha256) = match body {
                super::Body::Json(text) => {
                    let (resp, _) =
                        connected(|| req.header("Content-Type", "application/json").send(text)).map_err(|e| unanswered(e, Some(target)))?;
                    (resp, None)
                }
                super::Body::File { field, name, path } => {
                    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
                    let size = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len();
                    let boundary = multipart_boundary()?;
                    let (head, tail) = multipart_frame(&boundary, field, name);
                    let length = (head.len() as u64).saturating_add(size).saturating_add(tail.len() as u64);
                    let mut upload = Upload::new(head, file, size, tail);
                    rustgis_data::progress::begin(usize::try_from(length).unwrap_or(usize::MAX));
                    let req = req
                        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
                        .header("Content-Length", length.to_string())
                        .config()
                        .timeout_per_write(Some(UPLOAD_STALL))
                        .timeout_recv_response(Some(UPLOAD_ANSWER))
                        .timeout_recv_body(Some(UPLOAD_STALL))
                        .build();
                    let sent = connected(|| req.send(ureq::SendBody::from_reader(&mut upload)));
                    // Stopped by the upload itself (Cancel, a file that changed): said as it was.
                    if let Some(why) = upload.stopped.take() {
                        return Err(why.into());
                    }
                    // A write the server stopped taking, or an answer it held, given up after Cancel:
                    // said as Cancel.
                    if sent.is_err()
                        && let Err(e) = rustgis_data::progress::check()
                    {
                        return Err(e.to_string().into());
                    }
                    let (resp, _) = sent.map_err(|e| unanswered(e, Some(target)))?;
                    (resp, Some(upload.digest()))
                }
            };
            let status = resp.status().as_u16();
            diagnostics.answered(status);
            if (300..400).contains(&status) {
                return Err(Failure::without_answer(
                    "",
                    format!("http status: {status}: a redirect, which isn't followed"),
                    Reason::Status(status),
                ));
            }
            if !(200..300).contains(&status) {
                return Err(refused(&mut resp, &secrets));
            }
            let mut buf = Vec::new();
            let read = resp.body_mut().with_config().limit(MAX_BYTES as u64 + 2).reader().take(MAX_BYTES as u64 + 1).read_to_end(&mut buf);
            if let Err(e) = read {
                // An answer given up on after Cancel: said as Cancel.
                return Err(rustgis_data::progress::check().map_or_else(|c| c.to_string(), |()| e.to_string()).into());
            }
            if buf.len() > MAX_BYTES {
                return Err(format!("larger than {MAX_BYTES} bytes").into());
            }
            crate::logins::check(url).map_err(str::to_string)?;
            Ok(super::Posted { bytes: buf, sha256 })
        })();
        diagnostics.record(answer).map_err(|failure| {
            let text = failure.text();
            failure.with_code(if carried_login { crate::logins::scrub_error(&text) } else { text })
        })
    }

    /// A multipart boundary no file is likely to hold: 32 random hexadecimal digits.
    fn multipart_boundary() -> Result<String, String> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers for the upload: {e}"))?;
        Ok(format!("rustgis-{}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()))
    }

    /// What goes before and after a file sent as the multipart form field `field` under `name`.
    /// A quote, backslash or control character can't be in a header's quoted value: each becomes `_`.
    pub(super) fn multipart_frame(boundary: &str, field: &str, name: &str) -> (Vec<u8>, Vec<u8>) {
        let quoted = |s: &str| s.chars().map(|c| if c == '"' || c == '\\' || c.is_control() { '_' } else { c }).collect::<String>();
        let head = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
            quoted(field),
            quoted(name)
        );
        (head.into_bytes(), format!("\r\n--{boundary}--\r\n").into_bytes())
    }

    /// A file framed as a multipart form, read a piece at a time: what has been sent of it is hashed
    /// and counted, and Cancel is looked at before each piece.
    pub(super) struct Upload<R = std::fs::File> {
        head: std::io::Cursor<Vec<u8>>,
        file: R,
        /// What is left of the file to send: the size `Content-Length` was given for.
        left: u64,
        tail: std::io::Cursor<Vec<u8>>,
        hash: sha2::Sha256,
        /// Why it stopped, when it stopped itself rather than the connection failing.
        stopped: Option<String>,
    }

    impl<R: std::io::Read> Upload<R> {
        pub(super) fn new(head: Vec<u8>, file: R, size: u64, tail: Vec<u8>) -> Self {
            use sha2::Digest;
            Upload {
                head: std::io::Cursor::new(head),
                file,
                left: size,
                tail: std::io::Cursor::new(tail),
                hash: sha2::Sha256::new(),
                stopped: None,
            }
        }

        pub(super) fn digest(self) -> [u8; 32] {
            use sha2::Digest;
            self.hash.finalize().into()
        }

        #[cfg(test)]
        pub(super) fn stopped(&self) -> Option<&str> {
            self.stopped.as_deref()
        }

        fn stop(&mut self, why: String) -> std::io::Error {
            let error = std::io::Error::other(why.clone());
            self.stopped = Some(why);
            error
        }
    }

    impl<R: std::io::Read> std::io::Read for Upload<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            use sha2::Digest;
            if (self.head.position() as usize) < self.head.get_ref().len() {
                return self.head.read(buf);
            }
            if self.left > 0 {
                if let Err(e) = rustgis_data::progress::check().map_err(|e| e.to_string()).and_then(|()| super::check_current()) {
                    return Err(self.stop(e));
                }
                let most = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX)).min(UPLOAD_PIECE);
                let Some(piece) = buf.get_mut(..most) else { return Ok(0) };
                // The file's own read error stops the upload as said, so the transport doesn't take
                // it for a connection's and give it a network code (#4972).
                // Interrupted (EINTR) is asked again, as `io::Read` callers do.
                let n = loop {
                    match self.file.read(piece) {
                        Ok(n) => break n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(self.stop(format!("the file couldn't be read while it was sent: {e}"))),
                    }
                };
                if n == 0 {
                    return Err(self.stop("the file got shorter while it was sent".into()));
                }
                self.hash.update(piece.get(..n).unwrap_or_default());
                self.left -= n as u64;
                if let Err(e) = rustgis_data::progress::step(n) {
                    return Err(self.stop(e.to_string()));
                }
                return Ok(n);
            }
            self.tail.read(buf)
        }
    }

    /// The most of a file read and sent at once.
    const UPLOAD_PIECE: usize = 64 << 10;
    /// How long one write of an upload may wait for the server to take more, and how long the body
    /// of the server's answer, a short JSON document, may take once its head has come. Cancel is
    /// looked at between pieces and when a wait ends, so a server that stops reading or answering
    /// holds it this long, not the whole upload's time.
    #[cfg(not(test))]
    const UPLOAD_STALL: std::time::Duration = std::time::Duration::from_secs(60);
    #[cfg(test)]
    const UPLOAD_STALL: std::time::Duration = std::time::Duration::from_secs(3);
    /// How long the server may take to answer once it has the whole file: it stores and checks the
    /// file first. Cancel is looked at when the wait ends.
    #[cfg(not(test))]
    const UPLOAD_ANSWER: std::time::Duration = std::time::Duration::from_secs(600);
    #[cfg(test)]
    const UPLOAD_ANSWER: std::time::Duration = std::time::Duration::from_secs(2);

    /// Downloads on a thread of its own, so a large file doesn't hold up the tiles.
    #[cfg(test)]
    pub(super) fn download(url: String, done: DoneDetailed) {
        download_within(url, super::DOWNLOAD_TIMEOUT, &[], done);
    }

    #[cfg(test)]
    pub(super) fn download_within(url: String, timeout: std::time::Duration, omit: &'static [u16], done: DoneDetailed) {
        download_fetched_within(url, timeout, omit, Box::new(move |r| done(r.map(|f| f.bytes))));
    }

    pub(super) fn download_fetched_within(
        url: String,
        timeout: std::time::Duration,
        omit: &'static [u16],
        done: super::DoneFetchedDetailed,
    ) {
        let capture = Capture::current();
        let still = super::current_still();
        let progress = super::current_progress();
        answer_on_own_thread(
            done,
            |why| Err(Failure::from(why)),
            move |done| {
                super::with_optional_still(still, || {
                    super::with_progress(progress, || {
                        let _scope = capture.enter();
                        let r = super::check_current()
                            .map_err(Failure::from)
                            .and_then(|_| get_fetched_omitting(&download_agent(timeout), &url, omit));
                        done(r);
                    })
                })
            },
        );
    }

    /// Like [`download_fetched_within`], connecting only to internet addresses ([`public_agent`]).
    #[cfg(test)]
    pub(super) fn download_public_within(url: String, timeout: std::time::Duration, omit: &'static [u16], done: DoneDetailed) {
        download_fetched_public_within(url, timeout, omit, Box::new(move |r| done(r.map(|f| f.bytes))));
    }

    pub(super) fn download_fetched_public_within(
        url: String,
        timeout: std::time::Duration,
        omit: &'static [u16],
        done: super::DoneFetchedDetailed,
    ) {
        let capture = Capture::current();
        let still = super::current_still();
        let progress = super::current_progress();
        answer_on_own_thread(
            done,
            |why| Err(Failure::from(why)),
            move |done| {
                super::with_optional_still(still, || {
                    super::with_progress(progress, || {
                        let _scope = capture.enter();
                        let r = super::check_current().map_err(Failure::from).and_then(|_| {
                            fetch_answer(&public_agent(timeout), &url, Reach::Public, true, omit).map(|mut f| {
                                f.origin = f.origin.narrow_reach(Reach::Public);
                                f
                            })
                        });
                        done(r);
                    })
                })
            },
        );
    }

    /// Dispatches each queued read through the pool matching its inherited IP ceiling.
    fn work() {
        let q = queue();
        loop {
            let (url, done, host, capture, omit, still, ceiling, guard) = {
                let mut jobs = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let hosts: Vec<&str> = jobs.waiting.iter().map(|(_, h, _, _, _, _, _, _)| h.as_str()).collect();
                    if let Some(i) = pick(&hosts, &jobs.active) {
                        let (url, host, done, capture, omit, still, ceiling, guard) = jobs.waiting.remove(i);
                        *jobs.active.entry(host.clone()).or_insert(0) += 1;
                        break (url, done, host, capture, omit, still, ceiling, guard);
                    }
                    jobs = q.ready.wait(jobs).unwrap_or_else(|e| e.into_inner());
                }
            };
            let _scope = capture.enter();
            // A local file is opened, and its answer read, under the guard of the run that asked:
            // an agent's admitted read reaches the file it was admitted for only here (#4005).
            let result = with_guard(guard.clone(), || {
                super::with_optional_still(still.clone(), || {
                    super::check_current().map_err(|e| (e, None))?;
                    // A file's first read says what a refusing server answered (#3938); later reads and
                    // map tiles keep the status alone, so a server refusing many costs nothing more.
                    let detail = super::first_read(&url);
                    fetch_answer(worker_agent(&url, ceiling), &url, ceiling, detail, omit).map_err(|f| {
                        let cause = f.reason.transport();
                        (if detail { f.text() } else { f.message }, cause)
                    })
                })
            });
            {
                let mut jobs = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(n) = jobs.active.get_mut(&host) {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        jobs.active.remove(&host);
                    }
                }
            }
            // A job waiting for this server may go now.
            q.ready.notify_all();
            with_guard(guard, || super::with_optional_still(still, || done(result)));
        }
    }

    /// Fetches `url`, following up to 5 redirects. Checks the final network destination here,
    /// even when the address was already checked before expansion or signing; every redirect
    /// and every resolved connection is checked too.
    #[cfg(test)]
    pub(super) fn get(agent: &ureq::Agent, url: &str, omit: &'static [u16]) -> Result<Vec<u8>, String> {
        get_fetched(agent, url, omit).map(|f| f.bytes)
    }

    /// [`get`], keeping the answer's observed origin (the final address after redirects).
    #[cfg(test)]
    pub(super) fn get_fetched(agent: &ureq::Agent, url: &str, omit: &'static [u16]) -> Result<Fetched, String> {
        fetch_answer(agent, url, Reach::Local, false, omit).map_err(|f| f.message)
    }

    /// A body's read that gives up, at the next bytes that come, once its request is no longer
    /// wanted ([`super::current_still`]: a download's Cancel, or its owner gone), and counts what
    /// it reads into the download's [`super::Progress`], if it has one. A server that sends
    /// nothing more holds it until the agent's timeout, as before.
    struct Wanted<R>(R, Option<std::sync::Arc<super::Progress>>);

    impl<R: std::io::Read> Wanted<R> {
        /// `body`, a whole answer read for the request on this thread; `total` is what it says it
        /// holds. One that doesn't say leaves the download's total unknown (a Shapefile's part
        /// sent in chunks after one that said its size), rather than the bar full while it reads.
        fn new(body: R, total: Option<u64>) -> Self {
            let progress = super::current_progress();
            if let Some(p) = &progress {
                let known = total.map_or(0, |n| p.received().saturating_add(n));
                p.total.store(known, std::sync::atomic::Ordering::Relaxed);
            }
            Self(body, progress)
        }

        /// `body`, part of an answer (its last bytes), counted without touching the total.
        fn part(body: R) -> Self {
            Self(body, super::current_progress())
        }
    }

    impl<R: std::io::Read> std::io::Read for Wanted<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            super::check_current().map_err(|_| std::io::Error::other(super::CANCELLED_READ))?;
            let n = self.0.read(buf)?;
            if let Some(p) = &self.1 {
                p.done.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(n)
        }
    }

    /// What an answer says its body holds (`Content-Length`).
    fn body_length(resp: &ureq::http::Response<ureq::Body>) -> Option<u64> {
        resp.headers().get("content-length")?.to_str().ok()?.trim().parse().ok()
    }

    /// The User-Agent every request goes with.
    const USER_AGENT: &str = concat!("RustGIS/", env!("CARGO_PKG_VERSION"), " (+https://rustgis.app)");

    /// How long a range whose connection dropped before its bytes were in waits before each next
    /// try (#2886): some servers drop a share of the connections they are offered, and one drop
    /// would fail the whole window, file header or archive the range is for.
    const DROP_WAITS: [std::time::Duration; 4] = [
        std::time::Duration::from_millis(200),
        std::time::Duration::from_millis(500),
        std::time::Duration::from_secs(1),
        std::time::Duration::from_secs(2),
    ];
    /// No try starts later than this after the range was first asked for, so a server slow to drop
    /// its connections adds at most this to the agent's own time limit.
    const DROP_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

    /// Whether `e` says the other side dropped the connection: while it was made secure, after the
    /// request went, or before the whole body came. Not one refused, timed out or never found,
    /// which asking again at once wouldn't change.
    fn dropped(e: &std::io::Error) -> bool {
        use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
        matches!(e.kind(), BrokenPipe | ConnectionAborted | ConnectionReset | UnexpectedEof)
    }

    /// Waits `wait` out, or stops once the request is no longer wanted. A queued fetch keeps its
    /// place at its server meanwhile, so a server that drops connections isn't asked for more at
    /// once while it does.
    fn pause(wait: std::time::Duration) -> Result<(), String> {
        let end = std::time::Instant::now() + wait;
        loop {
            super::check_current()?;
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(std::time::Duration::from_millis(100)));
        }
    }

    /// The URL `unanswered` may name in its message, or `None` when a credentialed request
    /// redirected to a different host (which is server-chosen and may echo a secret, even after
    /// revocation).
    fn unanswered_url<'a>(redirects: usize, credentialed: bool, first_host: &str, at: &'a str) -> Option<&'a str> {
        if redirects > 0 && credentialed && host(at) != first_host { None } else { Some(at) }
    }

    /// A request to `url` that never got an answer: what kind of failure, for the user (#509), and a
    /// handshake the server refused said as such, with its host (#3891). When `url` is `None` (a
    /// server-chosen cross-host redirect after a credentialed hop), both the host prefix and any
    /// non-alert transport or resolver text are withheld so a redirected hostname cannot leak.
    pub(super) fn unanswered(e: ureq::Error, url: Option<&str>) -> Failure {
        let reason = match &e {
            ureq::Error::Timeout(_) => Reason::Timeout,
            ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => Reason::Timeout,
            // Refused here (an address on this computer or the local network), not unreachable.
            ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => Reason::Other,
            ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Io(_)
            | ureq::Error::Tls(_)
            | ureq::Error::Rustls(_) => Reason::Unreachable,
            _ => Reason::Other,
        };
        let message = match url {
            Some(url) => rustgis_data::http::error_text(&e, &host(url)),
            None if rustgis_data::http::handshake_refused(&e) => rustgis_data::http::error_text(&e, ""),
            None => match &e {
                ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => redirect_refused(&io.to_string()),
                _ if reason == Reason::Timeout => "redirect destination timed out".into(),
                _ => "redirect destination could not be reached".into(),
            },
        };
        Failure::without_answer("", message, reason)
    }

    /// An answer's `Retry-After` header, as sent.
    fn retry_after_header(resp: &ureq::http::Response<ureq::Body>) -> Option<&str> {
        resp.headers().get("retry-after").and_then(|v| v.to_str().ok())
    }

    /// Whether `text` repeats one of `secrets`, or any active login's, also in the ways a server may
    /// spell a value: with its `%XX` escapes (any case of hex digit) and its JSON string escapes read,
    /// in either order.
    fn spells_a_secret(text: &str, secrets: &[String]) -> bool {
        let echoed = |t: &str| crate::logins::scrub(t) != t || secrets.iter().any(|s| repeats(t, s));
        let decoded = rustgis_data::address::percent_decode(text);
        let unescaped = json_unescaped(text);
        echoed(text)
            || echoed(&decoded)
            || echoed(&unescaped)
            || echoed(&json_unescaped(&decoded))
            || echoed(&rustgis_data::address::percent_decode(&unescaped))
    }

    /// An answer with an error status (#509): its kept headers and the start of its body. One that
    /// repeats a secret the request carried (`secrets`, or any active login's) is dropped whole, not
    /// masked: a server that echoes a credential may echo it in a form no pattern matches. The body
    /// is checked as read (not as cut to the excerpt, which may end inside a token), and without
    /// its backslashes (a JSON string escapes `/` as `\/`).
    fn refused(resp: &mut ureq::http::Response<ureq::Body>, secrets: &[String]) -> Failure {
        use std::io::Read;
        let headers: Vec<(String, String)> = resp
            .headers()
            .iter()
            .filter(|(k, _)| crate::failure::KEPT_HEADERS.contains(&k.as_str()))
            .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
            .collect();
        let status = resp.status().as_u16();
        // Read as the request's other bodies are: a Cancel ends it at the next bytes, and the
        // agent's timeout bounds it. What came is checked for secrets either way; an answer not
        // read whole (cut short, or no longer wanted once read) then loses its excerpt, not shown
        // as if it were all the server said (#3938), and keeps its kept headers (a firewall's
        // name, a request id).
        let mut body = Vec::new();
        let read = Wanted(resp.body_mut().as_reader().take(crate::failure::MAX_BODY), None).read_to_end(&mut body);
        let whole = read.is_ok() && super::check_current().is_ok();
        let text = String::from_utf8_lossy(&body);
        let answered = Failure::answered("", status, &headers, &body).sent_as(USER_AGENT);
        // The excerpt and its text are checked as they would be shown too: a page's character references
        // (`&amp;`) are decoded for it, its markup flattened and its spaces collapsed, and the shown text,
        // which drops `( )`, is read again.
        let spelled = |t: &str| spells_a_secret(t, secrets);
        // A kept header as the diagnostics write it, `name: value`, so a secret that is that whole line counts too.
        let kept = crate::failure::KEPT_HEADERS.iter().filter_map(|k| answered.header(k).map(|v| format!("{k}: {v}")));
        if spelled(&text)
            || spelled(&text.replace('\\', ""))
            || headers.iter().any(|(_, v)| spelled(v))
            || kept.into_iter().any(|line| spelled(&line))
            || spelled(answered.excerpt().unwrap_or(""))
            || spelled(&answered.text())
        {
            let message = crate::failure::with_retry_after(format!("http status: {status}"), status, retry_after_header(resp));
            return Failure::without_answer("", message, Reason::Status(status));
        }
        if !whole {
            return Failure::answered("", status, &headers, &[]).sent_as(USER_AGENT);
        }
        answered
    }

    /// Adds `found` to `secrets`, each once and none empty.
    fn remember(secrets: &mut Vec<String>, found: impl IntoIterator<Item = String>) {
        for secret in found {
            if !secret.is_empty() && !secrets.contains(&secret) {
                secrets.push(secret);
            }
        }
    }

    /// Whether `text` repeats `secret`. One of [`WORD_SECRET`] characters or more is looked for anywhere. A
    /// shorter one (a 3-character key, a 2-character password) is in too many words to look for so: it
    /// counts only as a word of its own, with no letter or digit beside it, so `key abc` repeats `abc`
    /// and `abcdef` doesn't. Over-dropping is the safe direction. (An active login's own value is also
    /// matched by [`crate::logins::scrub`] whatever its length; an address's isn't, so it is looked for here.)
    fn repeats(text: &str, secret: &str) -> bool {
        if secret.chars().count() >= WORD_SECRET {
            return text.contains(secret);
        }
        text.match_indices(secret).any(|(at, _)| {
            let before = text.get(..at).and_then(|t| t.chars().next_back());
            let after = text.get(at + secret.len()..).and_then(|t| t.chars().next());
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
    }

    /// The fewest characters of a secret that is looked for anywhere in an answer ([`repeats`]).
    const WORD_SECRET: usize = 4;

    /// What a request to `address` carries that a refusal may repeat: its user and password (and the
    /// Basic header they make), and the values of its secret-named query parameters, decoded and as
    /// written.
    fn address_secrets(address: &str) -> Vec<String> {
        let rest = address.split_once("://").map_or(address, |(_, r)| r);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let mut found: Vec<String> = Vec::new();
        if let Some((userinfo, _)) = authority.rsplit_once('@') {
            let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
            let decoded = [user, password].map(rustgis_data::address::percent_decode);
            // Sent as a Basic `Authorization` header, which a server may echo as the base64 of the pair.
            for (user, password) in [(decoded[0].as_str(), decoded[1].as_str()), (user, password)] {
                found.extend(header_secrets(&crate::logins::basic(user, password)));
            }
            found.extend(decoded);
            found.extend([user, password].map(str::to_string));
        }
        let query = address.split('#').next().and_then(|a| a.split_once('?')).map_or("", |(_, q)| q);
        for pair in query.split(['&', ';']) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if rustgis_data::address::secret_key(name) {
                found.push(rustgis_data::address::form_decode(value));
                found.push(value.to_string());
            }
        }
        found.retain(|s| !s.is_empty());
        found
    }

    /// The value a query login puts in a request's address (`applied`, the address as sent), decoded and
    /// as written, whatever the pair's name: the last pair, where the login sets it, even when the address
    /// asked for already had the same one. A query login's key is not in the address asked for, and is no
    /// longer registered once the login is revoked. A header login leaves the address as it was.
    fn applied_secrets(applied: &crate::logins::Applied) -> Vec<String> {
        if applied.header.is_some() {
            return Vec::new();
        }
        let query = applied.url.split('#').next().and_then(|a| a.split_once('?')).map_or("", |(_, q)| q);
        let value = query.rsplit('&').next().and_then(|pair| pair.split_once('=')).map_or("", |(_, v)| v);
        vec![rustgis_data::address::form_decode(value), value.to_string()]
    }

    /// A header value a request carries as the secrets in it: itself, and what follows a scheme
    /// word (`Bearer abc` carries `abc`).
    pub(super) fn header_secrets(value: &str) -> impl Iterator<Item = String> {
        let token = value.split_once(' ').map(|(_, t)| t.to_string());
        // A Basic credential is `user:password` in base64: the pair and both parts are carried too,
        // as a login revoked while its request waits has no redaction patterns left for them.
        let basic = value
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .and_then(|(_, payload)| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, payload.trim()).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .into_iter()
            .flat_map(|pair| {
                let parts = pair.split_once(':').map(|(user, password)| [user.to_string(), password.to_string()]);
                std::iter::once(pair).chain(parts.into_iter().flatten())
            });
        std::iter::once(value.to_string()).chain(token).chain(basic).filter(|s| !s.is_empty())
    }

    /// `text` with its JSON string escapes read (`\u0053` is `S`, `\/` is `/`): an answer may spell a
    /// secret that way. A pair of `\u` surrogates is one character, a lone one is left out, and an escape
    /// that doesn't read leaves its characters as they are, less the backslash.
    pub(super) fn json_unescaped(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let hex4 = |at: usize| -> Option<u32> {
            let digits = chars.get(at..at.checked_add(4)?)?;
            if !digits.iter().all(char::is_ascii_hexdigit) {
                return None;
            }
            u32::from_str_radix(&digits.iter().collect::<String>(), 16).ok()
        };
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while let Some(&c) = chars.get(i) {
            i += 1;
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(&next) = chars.get(i) else { break };
            i += 1;
            match next {
                'u' => match hex4(i) {
                    Some(unit) => {
                        i += 4;
                        let low = (chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u'))
                            .then(|| hex4(i + 2))
                            .flatten()
                            .filter(|low| (0xdc00..0xe000).contains(low));
                        match (unit, low) {
                            (0xd800..0xdc00, Some(low)) => {
                                i += 6;
                                out.extend(char::from_u32(0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00)));
                            }
                            (0xd800..0xe000, _) => {}
                            _ => out.extend(char::from_u32(unit)),
                        }
                    }
                    None => out.push('u'),
                },
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' | 'f' => {}
                other => out.push(other),
            }
        }
        out
    }

    /// [`get`], telling what is known of a failure.
    #[cfg(test)]
    pub(super) fn get_detailed(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, Failure> {
        get_detailed_omitting(agent, url, &[])
    }

    /// [`get_detailed`], a status in `omit` not recorded as a failure.
    #[cfg(test)]
    pub(super) fn get_detailed_omitting(agent: &ureq::Agent, url: &str, omit: &'static [u16]) -> Result<Vec<u8>, Failure> {
        get_detailed_reaching(agent, url, Reach::Local, omit)
    }

    pub(super) fn get_fetched_omitting(agent: &ureq::Agent, url: &str, omit: &'static [u16]) -> Result<Fetched, Failure> {
        fetch_answer(agent, url, Reach::Local, true, omit).map_err(|f| Failure {
            url: if url.contains(rustgis_data::login_address::PREFIX) { crate::logins::scrub_error(url) } else { url.to_string() },
            ..f
        })
    }

    pub(super) fn get_detailed_reaching(agent: &ureq::Agent, url: &str, reach: Reach, omit: &'static [u16]) -> Result<Vec<u8>, Failure> {
        fetch_answer(agent, url, reach, true, omit).map(|f| f.bytes).map_err(|f| Failure {
            url: if url.contains(rustgis_data::login_address::PREFIX) { crate::logins::scrub_error(url) } else { url.to_string() },
            ..f
        })
    }

    /// A file's length from a `Content-Range` header (`bytes 0-0/1234`); none when the server
    /// doesn't know it (`*`), the file is empty or the header can't be read.
    pub(super) fn content_range_total(header: &str) -> Option<u64> {
        let (_, len) = header.rsplit_once('/')?;
        len.trim().parse::<u64>().ok().filter(|len| *len > 0)
    }

    /// The sign-ins' tokens a hop to `at` carries, as (header, value, whether a refusal must be
    /// status-only): none for a `bare` request (signed for S3, or read anonymously, as a plugin's
    /// `host.fetch` is), at any hop.
    /// - An Earthdata Login token goes to NASA's Earthdata data hosts only, asked for at each hop:
    ///   a redirect that leaves them (to a presigned address) goes without it.
    /// - A Copernicus Data Space sign-in's token goes to its data hosts only, asked for at each hop
    ///   like Earthdata's (and renewed first when it is about to expire). A hop carrying it makes a
    ///   refusal status-only: a server may echo the token back.
    /// - An ArcGIS sign-in's token goes to the portal and the servers it covers, asked for at each
    ///   hop like Earthdata's, unless the connection's own ArcGIS token applies ([`implicit_arcgis`]).
    /// - An Earth Engine sign-in's token goes to the tiles of its project's maps only, asked for at
    ///   each hop and renewed first like Copernicus's; its refusal gives Earth Engine's message, or
    ///   the status alone when that repeats a secret in any spelling.
    pub(super) fn sign_ins(bare: bool, login: Option<&crate::logins::Applied>, at: &str) -> Vec<(&'static str, String, bool)> {
        let mut out = Vec::new();
        if bare {
            return out;
        }
        if let Some(auth) = crate::earthdata::authorization(at) {
            out.push(("Authorization", auth, false));
        }
        if let Some(auth) = crate::copernicus::authorization_fresh(at) {
            out.push(("Authorization", auth, true));
        }
        if let Some(auth) = crate::ee_maps::authorization_for(at) {
            out.push(("Authorization", auth, true));
        }
        if let Some(auth) = implicit_arcgis(bare, login, at) {
            out.push(("X-Esri-Authorization", auth, false));
        }
        out
    }

    /// The portal sign-in's `X-Esri-Authorization` value for a hop to `at` (renewed first when it
    /// is about to expire), or `None`. A connection's own ArcGIS token outranks it: with one
    /// applied (already in the address) the sign-in's token is neither added nor renewed, and a
    /// refused or expired connection token never falls back to it. A `bare` request (signed for
    /// S3, or read anonymously) has none.
    pub(super) fn implicit_arcgis(bare: bool, login: Option<&crate::logins::Applied>, at: &str) -> Option<String> {
        if bare || login.is_some_and(|applied| applied.arcgis) {
            return None;
        }
        crate::arcgis_auth::authorization_fresh(at)
    }

    /// The answer to `url`; a refusal keeps the server's answer only when `detail` asks for it,
    /// as tiles a server doesn't have are routine and only their status is read, and then only
    /// when it is no signed or Copernicus request's, no expected status (`omit`), and the answer
    /// repeats no secret the request carried ([`refused`]). A status in
    /// `omit` is an expected answer: its failure isn't recorded, only noted once per server. A
    /// request carrying a login is recorded by its plain address and scrubbed text only
    /// ([`RequestDiagnostics::failed`]). `agent` must already enforce `initial` in its resolver;
    /// the worker selects that pool before dispatch. Redirects can only narrow it further. A range
    /// whose connection drops is asked for again from the start ([`DROP_WAITS`]), what came of it
    /// thrown away: its login and whether it is still wanted are checked again each time.
    pub(super) fn fetch_answer(
        agent: &ureq::Agent,
        url: &str,
        initial: Reach,
        detail: bool,
        omit: &'static [u16],
    ) -> Result<Fetched, Failure> {
        // A login test needs only the refusal status, even if a redirect drops the login.
        let detail = detail && !super::is_login_test(url);
        fetch_answer_with_public(agent, shared_public_agent(), url, initial, detail, omit, None)
    }

    /// Where [`fetch_answer_into`] puts a body, and the most bytes it may have.
    pub(super) struct Sink<'a> {
        pub(super) out: &'a mut dyn std::io::Write,
        pub(super) cap: u64,
    }

    /// [`fetch_answer`] for a whole file kept on disk: the body goes to `sink` a chunk at a time and
    /// the answer holds none of it. The cap is the sink's, not the marker's (which stops at
    /// [`MAX_DOWNLOAD`]).
    pub(super) fn fetch_answer_into(agent: &ureq::Agent, url: &str, initial: Reach, sink: &mut Sink<'_>) -> Result<Fetched, Failure> {
        fetch_answer_with_public(agent, shared_public_agent(), url, initial, true, &[], Some(sink))
    }

    /// The bytes read from a body at a time when it is kept on disk.
    const SAVE_CHUNK: usize = 64 << 10;

    /// Copies a body to `sink`, looking at Cancel before each chunk, and refusing one past the cap
    /// (before writing any when its length said so).
    pub(super) fn save_body(
        body: impl std::io::Read,
        total: Option<u64>,
        sink: &mut Sink<'_>,
        cut: &dyn Fn(std::io::Error) -> Failure,
    ) -> Result<(), Failure> {
        use std::io::Read;
        let cap = sink.cap;
        if total.is_some_and(|n| n > cap) {
            return Err(format!("larger than {cap} bytes").into());
        }
        // The decoded bytes are counted, so a compressed body can't expand past the cap.
        let mut body = Wanted::new(body, total).take(cap.saturating_add(1));
        let mut chunk = vec![0u8; SAVE_CHUNK];
        let mut written = 0u64;
        loop {
            if rustgis_data::progress::check().is_err() {
                return Err(super::CANCELLED_READ.into());
            }
            let n = match body.read(&mut chunk) {
                Ok(n) => n,
                // As `read_to_end` does: an interrupted read is tried again, not a failed download.
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(cut(e)),
            };
            let Some(part) = chunk.get(..n).filter(|p| !p.is_empty()) else { return Ok(()) };
            written = written.saturating_add(n as u64);
            if written > cap {
                return Err(format!("larger than {cap} bytes").into());
            }
            sink.out.write_all(part).map_err(|e| Failure::from(e.to_string()))?;
        }
    }

    /// The request path with both pools explicit, so redirect DNS is tested without live DNS.
    fn fetch_answer_with_public(
        agent: &ureq::Agent,
        public: &ureq::Agent,
        url: &str,
        initial: Reach,
        detail: bool,
        omit: &'static [u16],
        mut sink: Option<&mut Sink<'_>>,
    ) -> Result<Fetched, Failure> {
        use std::io::Read;
        // Kept over the tries of a dropped range: once any try carried a login, what comes back is
        // scrubbed, as after a single try that did.
        let mut carried_login = false;
        // Whether a hop carried a token whose refusal stays status-only (Copernicus's, which a server may echo).
        let mut status_only = false;
        // What the hops carried that an answer may repeat: its excerpt is left out when it does (#3892).
        let mut secrets: Vec<String> = Vec::new();
        // Local file failures are not network traffic.
        let local = crate::mbtiles::is_tile(url) || url.starts_with(LOCAL);
        let mut diagnostics = super::RequestDiagnostics::new(url, "GET");
        diagnostics.omit_statuses(omit);
        let dropped_now = std::cell::Cell::new(false);
        // A body that didn't come whole.
        let cut = |e: std::io::Error| {
            dropped_now.set(dropped(&e));
            Failure::from(e.to_string())
        };
        let mut attempt = || -> Result<Fetched, Failure> {
            super::check_current()?;
            if crate::mbtiles::is_tile(url) {
                return crate::mbtiles::read_local(url)
                    .map(|bytes| Fetched { validators: Default::default(), bytes, origin: Origin::named(url) })
                    .map_err(Failure::from);
            }
            if let Some(local) = url.strip_prefix(LOCAL) {
                let (path, range) = super::split_range(local);
                let (a, b) = range.ok_or("a local read without a range")?;
                let len = super::range_len(a, b).ok_or("a local read with an overflowing range")?;
                return crate::pmtiles::read_file(path, a, len)
                    .map(|bytes| Fetched { validators: Default::default(), bytes, origin: Origin::named(url) })
                    .map_err(Failure::from);
            }
            let (url, limit) = super::split_download_limit(url);
            let max = limit.unwrap_or(MAX_BYTES);
            let (url, mut tail) = super::split_tail(url);
            let (url, mut range) = super::split_range(url);
            if sink.is_some() && (range.is_some() || tail.is_some()) {
                return Err("a download kept on disk is of the whole file".into());
            }
            if let Some((a, b)) = range
                && super::range_len(a, b).is_none()
            {
                return Err("byte range is inverted or its length overflows".into());
            }
            // The last bytes asked for, while the file's length is asked for instead (see below).
            let mut measuring: Option<u64> = None;
            // Explicit service logins outrank implicit S3 endpoint signing.
            let prepared = super::prepare_get(url)?;
            let bare = prepared.bare();
            Origin { url: prepared.url.clone(), reach: initial }.check(&prepared.url)?;
            let mut at = prepared.url.clone();
            let mut ceiling = initial;
            let first_origin = crate::logins::origin(&at);
            let first_host = host(&at);
            let mut same_origin = true;
            let mut redirects = 0;
            let mut resp = loop {
                // The login goes to its own origin only: once a redirect leaves it, never again.
                let bound = crate::logins::inherit(url, &at);
                let login = if !bare && same_origin { crate::logins::apply(&bound)? } else { None };
                carried_login |= login.is_some();
                remember(&mut secrets, address_secrets(&at));
                if let Some(applied) = &login {
                    remember(&mut secrets, applied_secrets(applied));
                }
                let sending = if ceiling == Reach::Public && initial != Reach::Public { public } else { agent };
                let mut req = sending.get(login.as_ref().map_or(at.as_str(), |a| a.url.as_str()));
                if let Some((name, value)) = login.as_ref().and_then(|a| a.header.as_ref()) {
                    remember(&mut secrets, header_secrets(value));
                    req = req.header(name.as_str(), value.as_str());
                }
                if let Some((a, b)) = range {
                    req = req.header("Range", &format!("bytes={a}-{b}"));
                } else if let Some(n) = tail {
                    req = req.header("Range", &format!("bytes=-{n}"));
                }
                // A range of the file's own bytes: a server compressing its answer would count the
                // range in the compressed ones.
                if range.is_some() || tail.is_some() {
                    req = req.header("Accept-Encoding", "identity");
                }
                if redirects == 0 {
                    for (k, v) in &prepared.headers {
                        req = req.header(k.as_str(), v.as_str());
                    }
                }
                // `echo`: the token may come back in a refusal, which is then status-only.
                for (name, auth, echo) in sign_ins(bare, login.as_ref(), &at) {
                    carried_login |= echo;
                    status_only |= echo;
                    remember(&mut secrets, header_secrets(&auth));
                    req = req.header(name, &auth);
                }
                diagnostics.sending();
                super::check_current()?;
                // Narrowing the connection pool must retain the caller's download timeout.
                let req = if sending.config().timeouts().global == agent.config().timeouts().global {
                    req
                } else {
                    req.config().timeout_global(agent.config().timeouts().global).build()
                };
                // Recheck the original binding even after redirects dropped its credentials.
                crate::logins::check(url).map_err(str::to_string)?;
                let (mut resp, reached) = connected(|| req.call()).map_err(|e| {
                    dropped_now.set(matches!(&e, ureq::Error::Io(io) if dropped(io)));
                    unanswered(e, unanswered_url(redirects, carried_login || !secrets.is_empty(), &first_host, &at))
                })?;
                ceiling = ceiling.narrow(reached);
                let status = resp.status().as_u16();
                diagnostics.answered(status);
                // A data host refusing the request (or the token): say what to do. Not to an anonymous
                // request, which carried no token: signing in again wouldn't change its answer, a
                // plain refusal (below).
                if status == 401 && !prepared.anonymous && crate::earthdata::is_data_host(&at) {
                    return Err(Failure::without_answer("", crate::earthdata::refused_message(url), Reason::Status(status)));
                }
                if status == 401 && !prepared.anonymous && crate::copernicus::is_data_host(&at) {
                    return Err(Failure::without_answer("", crate::copernicus::refused_message(url), Reason::Status(status)));
                }
                // An Earth Engine map's tile refused, or its map gone (not a routine missing tile).
                if !bare && let Some(message) = crate::ee_maps::tile_refused(&at, status) {
                    return Err(Failure::without_answer("", message.to_string(), Reason::Status(status)));
                }
                // Another refusal of one: a computation that failed is found out here, as its map is
                // made before anything is computed (#5550), so Earth Engine's message is kept.
                if !bare && status >= 400 && crate::ee_maps::map_tile_project(&at).is_some() {
                    use std::io::Read;
                    let mut body = Vec::new();
                    // Cut short, it isn't JSON: the status alone is said.
                    let _ = Wanted(resp.body_mut().as_reader().take(crate::failure::MAX_BODY), None).read_to_end(&mut body);
                    let text = String::from_utf8_lossy(&body);
                    let repeats = spells_a_secret(&text, &secrets) || spells_a_secret(&text.replace('\\', ""), &secrets);
                    let message = crate::ee_maps::refusal(status, if repeats { &[][..] } else { &body[..] });
                    let message = crate::failure::with_retry_after(message, status, retry_after_header(&resp));
                    return Err(Failure::without_answer("", message, Reason::Status(status)));
                }
                // A store that serves ranges but not the last bytes by their count (GitHub's release
                // files, on Azure storage, answer `bytes=-n` with 501): the file's length from a
                // one-byte range's `Content-Range`, then the last bytes by their place, at the same
                // address. A server that gives no length goes on as one without ranges; the one-byte
                // range redirected is asked for again where it leads, and refused fails as any refusal.
                if let Some(n) = tail.filter(|_| status == 501 && range.is_none()) {
                    rustgis_data::progress::check().map_err(|_| super::CANCELLED_READ)?;
                    (measuring, tail, range) = (Some(n), None, Some((0, 0)));
                    continue;
                }
                if let Some(n) = measuring.filter(|_| status < 300) {
                    measuring = None;
                    let header = resp.headers().get("content-range").and_then(|v| v.to_str().ok());
                    match header.filter(|_| status == 206).and_then(content_range_total) {
                        Some(len) => {
                            range = Some((len.saturating_sub(n), len - 1));
                            // The probe's byte read, so its connection goes back to the pool for the
                            // next request; a body that won't read is left, the request goes on.
                            let _ = resp.body_mut().with_config().limit(64).read_to_vec();
                            continue;
                        }
                        None => return Err(rustgis_data::diagnostics::message_with_address(url, super::NO_RANGES).into()),
                    }
                }
                // Another such store ignores the last bytes' range and sends the whole file (Azure
                // Blob storage, read without a sign-in): its length is in this answer, so the last
                // bytes are asked for by their place, and this body, however large, is left unread.
                // A server without ranges sends the whole file again, which is refused as such below.
                if let Some(n) = tail.filter(|n| status == 200 && *n > 0)
                    && let Some(len) = body_length(&resp).filter(|len| *len > n)
                {
                    rustgis_data::progress::check().map_err(|_| super::CANCELLED_READ)?;
                    (tail, range) = (None, Some((len - n, len - 1)));
                    continue;
                }
                if status >= 400 {
                    // A signed request or a hop carrying a token a server may echo (`status_only`)
                    // makes the refusal status-only, as does a status the caller expects. After a
                    // login, even a cross-origin redirect or a revocation, the answer is kept only
                    // when it repeats nothing the request carried ([`refused`]).
                    let refusal = if detail && !prepared.signed && !status_only && !omit.contains(&status) {
                        refused(&mut resp, &secrets)
                    } else {
                        Failure::without_answer(
                            "",
                            crate::failure::with_retry_after(format!("http status: {status}"), status, retry_after_header(&resp)),
                            Reason::Status(status),
                        )
                    };
                    return Err(Failure { elsewhere: !same_origin, ..refusal });
                }
                if !resp.status().is_redirection() {
                    break resp;
                }
                // A signed request goes only where its credentials are for.
                if prepared.signed {
                    return Err(format!(
                        "{url}: the S3 endpoint answered with a redirect (HTTP {}), which a signed request doesn't follow: \
                         check the connection's region and endpoint",
                        resp.status().as_u16()
                    )
                    .into());
                }
                let location = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or("a redirect with no Location")?;
                let next = crate::template::join(&at, location);
                // An Earthdata data host sends a request it didn't accept to Earthdata Login.
                if crate::earthdata::is_data_host(&at) && crate::earthdata::is_login(&next) {
                    let message = if prepared.anonymous {
                        rustgis_data::diagnostics::message_with_address(
                            crate::s3::split_anonymous(url).0,
                            "the data host asks for a sign-in, which an anonymous read doesn't carry",
                        )
                    } else {
                        crate::earthdata::refused_message(url)
                    };
                    return Err(Failure::without_answer("", message, Reason::Status(401)));
                }
                // Where a redirect leads is the server's choice, not the user's. A server can echo
                // a login in its chosen destination, even after revocation.
                Origin { url: at.clone(), reach: ceiling }
                    .check(&next)
                    .map_err(|e| if carried_login { redirect_refused(&e) } else { e })?;
                // Never from HTTPS down to plain HTTP, however either scheme is written.
                if crate::address::is_https(&at) && !crate::address::is_https(&next) {
                    return Err(if carried_login {
                        DOWNGRADE_REDIRECT.into()
                    } else {
                        rustgis_data::diagnostics::message_with_address(&next, DOWNGRADE_REDIRECT).into()
                    });
                }
                redirects += 1;
                if redirects > 5 {
                    return Err("too many redirects".into());
                }
                same_origin &= crate::logins::origin(&next) == first_origin;
                at = next;
            };
            let retained = if same_origin || crate::s3::split_anonymous(url).1 { crate::address::inherit(url, &at)? } else { at };
            let origin = Origin { url: retained, reach: ceiling };
            // Entity tags are opaque octets, including obs-text: the text-header accessor
            // rejects those bytes. This injective mapping preserves equality without decoding.
            let etag = resp.headers().get("etag").map(|v| v.as_bytes().iter().copied().map(char::from).collect::<String>());
            let validators =
                super::Validators::from_headers(etag.as_deref(), resp.headers().get("last-modified").and_then(|v| v.to_str().ok()));
            if resp.status().as_u16() == 204 {
                return Ok(Fetched { validators, bytes: Vec::new(), origin });
            }
            // A range asked for and the whole file answered (200): fine for a range from the start
            // that holds the whole file (a small archive's header read), cut to the range; otherwise
            // the server doesn't do ranges.
            let whole = range.is_some() && resp.status().as_u16() != 206;
            if let Some((a, _)) = range.filter(|_| whole)
                && a > 0
            {
                return Err(rustgis_data::diagnostics::message_with_address(url, super::NO_RANGES).into());
            }
            // A range or the last bytes answered (206) with other octets than asked for: never read
            // as them. An answer may end sooner (the file's end), never start elsewhere or run past
            // the range; the last bytes may be fewer only when they are the whole file.
            let partial = resp.status().as_u16() == 206;
            let content_range = resp.headers().get("content-range").and_then(|v| v.to_str().ok()).map(str::to_string);
            if let Some(why) = super::other_part(range, tail, content_range.as_deref()).filter(|_| partial) {
                return Err(rustgis_data::diagnostics::message_with_address(url, &why).into());
            }
            let mut buf = Vec::new();
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()).into());
            }
            // A file kept on disk is the whole of it, never a part.
            if let Some(sink) = sink.as_deref_mut() {
                if range.is_some() || tail.is_some() {
                    return Err("a download kept on disk is of the whole file".into());
                }
                if partial {
                    return Err(rustgis_data::diagnostics::message_with_address(
                        url,
                        "the server answered with partial content (HTTP 206) when the whole file was asked for",
                    )
                    .into());
                }
                let total = body_length(&resp);
                save_body(resp.body_mut().with_config().limit(sink.cap.saturating_add(2)).reader(), total, sink, &cut)?;
                return Ok(Fetched { validators, bytes: buf, origin });
            }
            // The last bytes asked for and the whole file answered: fine when it is no longer.
            if let Some(n) = tail.filter(|_| resp.status().as_u16() != 206) {
                // Read one byte past `n` (no more, and no error at the limit): a longer file is
                // reported as a server without ranges, so the file is downloaded whole instead.
                let limit = n.min(max as u64).saturating_add(1);
                Wanted::part(resp.body_mut().with_config().limit(limit.saturating_add(1)).reader())
                    .take(limit)
                    .read_to_end(&mut buf)
                    .map_err(cut)?;
                if buf.len() as u64 > n {
                    return Err(rustgis_data::diagnostics::message_with_address(url, super::NO_RANGES).into());
                }
                if buf.len() > max {
                    return Err(format!("larger than {max} bytes").into());
                }
                return Ok(Fetched { validators, bytes: buf, origin });
            }
            // ureq limits the wire bytes; `take` also caps the decoded bytes when gzip expands them.
            // A range from the start answered whole is read one byte past the range, no further
            // (#3936): a longer file is a server without ranges, however large. Only the decoded
            // bytes follow the range: a gzipped answer can take more wire bytes than it decodes to.
            // A part answered as one (206) is read one byte past it too: a longer body isn't the part
            // asked for (#4590), unless it is the whole file, stored gzipped. (ureq leaves out the
            // `Content-Length` of an answer it decodes.)
            let total = body_length(&resp);
            let part = super::part_len(range, tail, content_range.as_deref().filter(|_| partial), total);
            let cap = part.map_or(max as u64, |len| len.min(max as u64));
            Wanted::new(resp.body_mut().with_config().limit(max as u64 + 2).reader(), total)
                .take(cap.saturating_add(1))
                .read_to_end(&mut buf)
                .map_err(cut)?;
            if partial && part.is_some_and(|len| buf.len() as u64 > len) {
                return Err(rustgis_data::diagnostics::message_with_address(url, &super::longer_part(range, tail)).into());
            }
            if buf.len() > max {
                return Err(format!("larger than {max} bytes").into());
            }
            if partial
                && (range.is_some() || tail.is_some())
                && let Some(why) = super::short_part(content_range.as_deref(), total, buf.len() as u64)
            {
                return Err(rustgis_data::diagnostics::message_with_address(url, &why).into());
            }
            if let Some((a, b)) = range.filter(|_| whole) {
                let len = super::range_len(a, b).ok_or("byte range is inverted or its length overflows")?;
                if buf.len() as u64 > len {
                    return Err(rustgis_data::diagnostics::message_with_address(url, super::NO_RANGES).into());
                }
                buf.truncate(usize::try_from(len).unwrap_or(usize::MAX));
            }
            Ok(Fetched { validators, bytes: buf, origin })
        };
        let (plain, tail) = super::split_tail(super::split_download_limit(url).0);
        let ranged = tail.is_some() || super::split_range(plain).1.is_some();
        let asked = std::time::Instant::now();
        let mut drops = 0;
        let answer = loop {
            dropped_now.set(false);
            let mut failure = match attempt() {
                Err(failure) if ranged && dropped_now.get() => failure,
                answer => break answer,
            };
            let wait = DROP_WAITS.get(drops).filter(|w| asked.elapsed() + **w <= DROP_WITHIN);
            drops += 1;
            let Some(wait) = wait else {
                failure.message = crate::failure::with_drops(&failure.message, drops);
                break Err(failure);
            };
            if let Err(e) = pause(*wait) {
                break Err(e.into());
            }
        };
        let result = if local { answer } else { diagnostics.record(answer) };
        let result = crate::logins::check(super::resource_of(url)).map_err(Failure::from).and(result);
        result.map_err(|mut f| {
            if carried_login {
                f.message = crate::logins::scrub_error(&f.message);
                f.url = crate::logins::scrub_error(&f.url);
            }
            f
        })
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use super::{Done, DoneFetchedDetailed, FetchedDone};

    /// Keeps the destination ceiling with queued work; the web build requires its own fetcher.
    pub(super) fn fetch_reached(url: String, _ceiling: crate::address::Reach, done: super::CausedDone, _omit: &'static [u16]) {
        done(Err((rustgis_data::diagnostics::message_with_address(&url, "this build has no way to fetch tiles"), None)));
    }

    pub(super) fn fetch(url: String, done: Done, _omit: &'static [u16]) {
        done(Err(rustgis_data::diagnostics::message_with_address(&url, "this build has no way to fetch tiles")));
    }

    pub(super) fn download_fetched_within(url: String, _timeout: std::time::Duration, _omit: &'static [u16], done: DoneFetchedDetailed) {
        let message = rustgis_data::diagnostics::message_with_address(&url, "this build has no way to fetch tiles");
        done(Err(crate::failure::Failure::new(&url, message)));
    }

    pub(super) fn download_fetched_public_within(
        url: String,
        timeout: std::time::Duration,
        omit: &'static [u16],
        done: DoneFetchedDetailed,
    ) {
        download_fetched_within(url, timeout, omit, done);
    }

    pub(super) fn post_fetched(url: String, _post: super::Post, _ceiling: crate::address::Reach, done: FetchedDone) {
        done(Err(format!("no browser POST transport for {url}")));
    }

    pub(super) fn head(url: String, _ceiling: crate::address::Reach, done: super::HeadDone) {
        done(Err(rustgis_data::diagnostics::message_with_address(&url, "this build has no way to send requests")));
    }

    pub(super) fn fetch_local(url: String, done: Done) {
        let (path, _) = super::split_range(&url);
        done(Err(format!("{path}: the web app reads PMTiles archives from web addresses only")));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[expect(clippy::unwrap_used, clippy::disallowed_methods, reason = "a failure in a test's own server fails the test, as it should")]
mod upload_tests;

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    #[test]
    fn only_an_answer_past_its_limit_counts_as_one() {
        for e in [
            "larger than 16 bytes",
            "https://x.org/list: larger than 16 bytes",
            "64 bytes is too large",
            "https://x.org/list: 64 bytes is too large",
        ] {
            assert!(past_limit(e), "{e}");
        }
        for e in [
            "HTTP 401",
            "http status: 500: larger than 16 bytes",
            "http status: 500: 64 bytes is too large",
            "many bytes is too large",
            "timed out",
        ] {
            assert!(!past_limit(e), "{e}");
        }
    }

    /// A sign-in answer of `max` bytes is read whole; one byte more is refused, as is an endless
    /// one, which stops at `max + 1` bytes instead of growing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn read_bounded_refuses_an_answer_past_its_limit() {
        let body = |n: usize| ureq::Body::builder().data(vec![b'a'; n]);
        assert_eq!(read_bounded(body(16), 16).unwrap(), vec![b'a'; 16]);
        assert!(read_bounded(body(17), 16).unwrap_err().contains("larger than 16 bytes"));
        let endless = ureq::Body::builder().reader(std::io::repeat(b'x'));
        assert!(read_bounded(endless, 64).unwrap_err().contains("larger than 64 bytes"));
    }

    #[test]
    fn policy_refusals_group_paths_without_evicting_other_diagnostics() {
        let _turn = turn();
        let history = rustgis_data::diagnostics::History::default();
        let _capture = history.enter();
        for i in 0..20 {
            let url = format!("http://127.0.0.1/{i}/0/0");
            for asked in [
                url.clone(),
                crate::s3::anonymous(&url),
                rustgis_data::s3_address::bind("0123456789abcdef", "http://127.0.0.1", &url).unwrap(),
                rustgis_data::s3_address::bind("0123456789abcdef", "http://127.0.0.1", &format!("s3://fixture-bucket/{i}/0/0")).unwrap(),
            ] {
                let reason = crate::address::check_reach(&asked, crate::address::Reach::Public).unwrap_err();
                note_refusal(&asked, &reason);
            }
        }
        assert_eq!(history.records().len(), 1, "expanded paths must share a policy diagnostic");
        assert_eq!(history.records()[0].network.as_ref().unwrap().url, "http://127.0.0.1");
        assert_eq!(history.records()[0].message, "a document on the web can't point into the local network");
        note_refusal("http://127.0.0.1/other", "different refusal");
        note_refusal("http://127.0.0.2/0", "different refusal");
        assert_eq!(history.records().len(), 3);
        history.clear();
        note_refusal("http://127.0.0.1/0", "different refusal");
        assert_eq!(history.records().len(), 1);
    }
    /// Runs a fixture that needs stable process-wide cache entries without unrelated login
    /// revocation clearing them. The exact named child must execute its existing assertions.
    #[cfg(not(target_arch = "wasm32"))]
    fn isolate_cache_fixture(name: &str) -> bool {
        const MARK: &str = "RUSTGIS_TEST_CACHE_FIXTURE";
        if std::env::var(MARK).as_deref() == Ok(name) {
            return false;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(MARK, name)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{name}:\n{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed; 0 failed"), "the child must run exactly {name}: {stdout}");
        true
    }

    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn late_old_completion_cannot_overwrite_new_header_tiles() {
        let _turn = turn();
        for same_version_reload in [false, true] {
            let url = "https://rendered-replacement.example/image.tif";
            let file = rustgis_data::raster::cog::example(64, 16);
            let tag = Arc::new(Mutex::new("\"one\""));
            let version = tag.clone();
            set_fetcher_with_origin(move |address, ceiling, done, _| {
                let (a, b) = split_range(&address).1.unwrap();
                done(Ok(Fetched {
                    bytes: file[a as usize..((b + 1) as usize).min(file.len())].to_vec(),
                    validators: Validators::from_headers(Some(*version.lock().unwrap()), None),
                    origin: crate::address::Origin::named(resource_of(&address)).narrow_reach(ceiling),
                }));
            });
            let old = crate::cog::info_blocking(url).unwrap();
            let key = format!("cog:0/0/0@{url}");
            IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
            // The same finalizer a browser decoder holds after its bytes have arrived.
            let late = Answer {
                key: key.clone(),
                host: "rendered-replacement.example".into(),
                epoch: archive_epoch(url),
                asked_at: crate::mbtiles::epoch(),
                entry: Some(Entry::Ready(Arc::new(Payload::Json(serde_json::json!("old"))), 64, None)),
                ceiling: crate::address::Reach::Local,
            };
            *tag.lock().unwrap() = if same_version_reload { "\"one\"" } else { "\"two\"" };
            let new = held_to_public(true, || crate::cog::info_blocking(url)).unwrap();
            assert!(!Arc::ptr_eq(&old, &new));
            *tag.lock().unwrap() = "\"two\"";
            let at = old.layout.transform.to_world(1.5, 0.5);
            assert!(crate::cog::read_point_blocking(old, url.into(), at).is_err_and(|e| e.contains("changed")));
            let fresh = Arc::new(Payload::Json(serde_json::json!("fresh")));
            store(&key, Entry::Ready(fresh.clone(), 64, None));
            drop(late);
            assert!(Arc::ptr_eq(&peek(&key).unwrap(), &fresh), "old rendered completion replaced the new header's pixels");
            forget(url);
        }
    }

    #[test]
    fn archive_reload_excludes_old_decodes_and_keeps_other_sources() {
        let _turn = crate::cache::turn();
        let archive = "/cache-generation-regression.pmtiles";
        let tile = format!("pmtiles:0/0/0@{archive}");
        let other = "mbtiles:0/0/0@/cache-generation-other.mbtiles";
        let old_epoch = archive_epoch(archive);
        let mut c = Cache::default();
        keep(&mut c, &tile, Entry::Ready(Arc::new(Payload::Json(serde_json::json!("old"))), 64, None));
        keep(&mut c, other, Entry::Ready(Arc::new(Payload::Empty), 64, None));
        let other_payload = match &c.slots[other].entry {
            Entry::Ready(payload, _, _) => payload.clone(),
            _ => panic!("ready tile"),
        };
        let pending = format!("pmtiles:1/0/0@{archive}");
        c.slots.insert(
            pending.clone(),
            Slot {
                entry: Entry::Pending,
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: old_epoch,
            },
        );
        reload_archive(archive);
        c.forget_archive(archive);
        assert!(!c.slots.contains_key(&tile) && !c.slots.contains_key(&pending));
        assert_eq!(c.bytes, 64);
        let fresh_epoch = archive_epoch(archive);
        c.slots.insert(
            tile.clone(),
            Slot {
                entry: Entry::Pending,
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: fresh_epoch,
            },
        );
        assert!(
            if_archive_current(&tile, old_epoch, || {
                keep(&mut c, &tile, Entry::Ready(Arc::new(Payload::Json(serde_json::json!("stale"))), 64, None));
            })
            .is_none()
        );
        assert!(matches!(c.slots[&tile].entry, Entry::Pending));
        if_archive_current(&tile, fresh_epoch, || {
            keep(&mut c, &tile, Entry::Ready(Arc::new(Payload::Json(serde_json::json!("fresh"))), 64, None));
        });
        assert!(matches!(&c.slots[&tile].entry, Entry::Ready(p, _, _) if matches!(p.as_ref(), Payload::Json(v) if v == "fresh")));
        assert!(matches!(&c.slots[other].entry, Entry::Ready(p, _, _) if Arc::ptr_eq(p, &other_payload)));
        assert_eq!(resource_of(other), "/cache-generation-other.mbtiles");
    }

    #[test]
    fn delayed_archive_answers_cannot_replace_new_pixels_or_remove_new_pending_reads() {
        let _turn = crate::cache::turn();
        for scheme in ["pmtiles", "mbtiles"] {
            let archive = format!("/delayed-answer.{scheme}");
            let key = format!("{scheme}:0/0/0@{archive}");
            let old_epoch = archive_epoch(&archive);
            let mut old_picture = Pixmap::new(1, 1).unwrap();
            old_picture.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
            // Hold the production completion object after decoding, as an asynchronous decoder
            // does. No worker timing or process-wide fetcher replacement is involved.
            IN_FLIGHT.fetch_add(2, Ordering::Relaxed);
            let late = Answer {
                key: key.clone(),
                host: "delayed-answer.test".into(),
                epoch: old_epoch,
                asked_at: crate::mbtiles::epoch(),
                entry: Some(Entry::Ready(Arc::new(Payload::Image(old_picture)), 4, None)),
                ceiling: crate::address::Reach::Local,
            };
            let unanswered = Answer {
                key: key.clone(),
                host: "delayed-answer.test".into(),
                epoch: old_epoch,
                asked_at: crate::mbtiles::epoch(),
                entry: None,
                ceiling: crate::address::Reach::Local,
            };
            reload_archive(&archive);
            let current = archive_epoch(&archive);
            lock().slots.insert(
                key.clone(),
                Slot {
                    entry: Entry::Pending,
                    ceiling: crate::address::Reach::Local,
                    other: None,
                    used: 0,
                    asked: Instant::now(),
                    epoch: current,
                },
            );
            drop(unanswered);
            assert!(matches!(lock().slots.get(&key).map(|s| &s.entry), Some(Entry::Pending)));
            let mut fresh_picture = Pixmap::new(1, 1).unwrap();
            fresh_picture.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
            let fresh = Arc::new(Payload::Image(fresh_picture));
            store(&key, Entry::Ready(fresh.clone(), 4, None));
            drop(late);
            assert!(Arc::ptr_eq(&peek(&key).unwrap(), &fresh), "an old {scheme} decode replaced the new pixels");
            reload_archive(&archive);
        }
    }

    #[test]
    fn pmtiles_names_that_resemble_cog_looks_reload_whole() {
        let _turn = turn();
        for suffix in ["cube=1", "dequantize=1"] {
            let archive = format!("/archive-look#{suffix}.pmtiles");
            let key = format!("pmtiles:0/0/0@{archive}");
            let mut old_picture = Pixmap::new(1, 1).unwrap();
            old_picture.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
            let old = Arc::new(Payload::Image(old_picture));
            store(&key, Entry::Ready(old.clone(), 4, None));
            IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
            let late = Answer {
                key: key.clone(),
                host: "archive-look.test".into(),
                epoch: archive_epoch(&key),
                asked_at: crate::mbtiles::epoch(),
                entry: Some(Entry::Ready(old, 4, None)),
                ceiling: crate::address::Reach::Local,
            };
            reload_archive(&archive);
            assert!(peek(&key).is_none(), "reload retained old pixels for {archive}");
            let mut fresh_picture = Pixmap::new(1, 1).unwrap();
            fresh_picture.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
            let fresh = Arc::new(Payload::Image(fresh_picture));
            store(&key, Entry::Ready(fresh.clone(), 4, None));
            drop(late);
            assert!(Arc::ptr_eq(&peek(&key).unwrap(), &fresh), "old completion replaced fresh pixels for {archive}");
            forget(&archive);
            assert!(peek(&key).is_none(), "forget retained pixels for {archive}");
        }
    }

    /// A full record of forgotten files is emptied. A tile asked for before that can't be told, so
    /// it isn't kept and is asked for again; one asked for since is, and so is what isn't MBTiles.
    #[test]
    fn a_full_record_of_forgotten_files_has_older_tiles_read_again() {
        // A turn: another test forgetting files meanwhile could empty the record of them.
        let _turn = turn();
        let archive = |i: usize| format!("/forgotten-{i}.mbtiles");
        let key = crate::mbtiles::template(&archive(0)).replace("{z}", "0").replace("{x}", "0").replace("{y}", "0");
        let failed = |why: &str| Some(Entry::Failed(why.into(), Instant::now()));
        let old = crate::mbtiles::epoch();
        let revision = archive_epoch(&key);
        lock().slots.insert(
            key.clone(),
            Slot {
                entry: Entry::Pending,
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: revision,
            },
        );
        for i in 0..=crate::mbtiles::MAX_FORGOTTEN {
            crate::mbtiles::forget_archive(&archive(i));
        }
        assert!(crate::mbtiles::forgotten_len() <= crate::mbtiles::MAX_FORGOTTEN);
        assert!(!crate::mbtiles::forgotten_since(&key, old), "the record no longer holds it");

        land(&key, failed("old file"), old, crate::address::Reach::Local);
        assert!(!lock().slots.contains_key(&key));
        land(&key, failed("new file"), crate::mbtiles::epoch(), crate::address::Reach::Local);
        assert!(matches!(lock().slots.get(&key).map(|s| &s.entry), Some(Entry::Failed(why, _)) if why == "new file"));
        land("test://not-mbtiles/forgotten.json", failed("kept"), old, crate::address::Reach::Local);
        assert!(lock().slots.remove("test://not-mbtiles/forgotten.json").is_some());
        forget(&archive(0));
    }

    /// An MBTiles file whose name reads like a COG's look (`#cube=1`) is forgotten under its whole
    /// path, the one its tiles name: its tiles go, and a read of it under way isn't kept.
    #[test]
    fn an_mbtiles_file_named_like_a_look_is_forgotten_whole() {
        let _turn = turn();
        let archive = "/maps#cube=1.mbtiles";
        let key = crate::mbtiles::template(archive).replace("{z}", "0").replace("{x}", "0").replace("{y}", "0");
        let old = crate::mbtiles::epoch();
        let revision = archive_epoch(&key);
        lock().slots.insert(
            key.clone(),
            Slot {
                entry: Entry::Failed("old file".into(), Instant::now()),
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: revision,
            },
        );
        forget(archive);
        assert!(!lock().slots.contains_key(&key));
        assert!(crate::mbtiles::forgotten_since(&key, old), "the file is recorded under the path its tiles name");
        land(&key, Some(Entry::Failed("old file".into(), Instant::now())), old, crate::address::Reach::Local);
        assert!(!lock().slots.contains_key(&key));
    }

    /// A tile still being read when its MBTiles file is forgotten isn't kept when it lands, even
    /// after the same tile was asked for again and answered; a read begun since is.
    #[test]
    fn a_forgotten_mbtiles_file_drops_the_tile_being_read() {
        // A turn: another test forgetting files meanwhile could empty the record of them.
        let _turn = turn();
        let archive = "/forgotten-pending.mbtiles";
        let key = crate::mbtiles::template(archive).replace("{z}", "0").replace("{x}", "0").replace("{y}", "0");
        let failed = |why: &str| Some(Entry::Failed(why.into(), Instant::now()));
        let kept = || match lock().slots.get(&key).map(|s| &s.entry) {
            Some(Entry::Failed(why, _)) => Some(why.clone()),
            _ => None,
        };

        let old = crate::mbtiles::epoch();
        let revision = archive_epoch(&key);
        lock().slots.insert(
            key.clone(),
            Slot {
                entry: Entry::Pending,
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: revision,
            },
        );
        forget(archive);
        land(&key, failed("old file"), old, crate::address::Reach::Local);
        assert_eq!(kept(), None);
        assert!(!lock().slots.contains_key(&key));

        // Asked for again before the old read is over: the new read lands first, or last.
        land(&key, failed("new file"), crate::mbtiles::epoch(), crate::address::Reach::Local);
        land(&key, failed("old file"), old, crate::address::Reach::Local);
        assert_eq!(kept().as_deref(), Some("new file"));
        forget(archive);

        // Or the old one lands while the new one is pending: the new one's answer is what stays.
        let new = crate::mbtiles::epoch();
        lock().slots.insert(
            key.clone(),
            Slot {
                entry: Entry::Pending,
                ceiling: crate::address::Reach::Local,
                other: None,
                used: 0,
                asked: Instant::now(),
                epoch: revision,
            },
        );
        land(&key, failed("old file"), old, crate::address::Reach::Local);
        assert!(matches!(lock().slots.get(&key), Some(Slot { entry: Entry::Pending, .. })), "the new read's slot stays");
        land(&key, None, old, crate::address::Reach::Local);
        assert!(matches!(lock().slots.get(&key), Some(Slot { entry: Entry::Pending, .. })), "also if the old read went unanswered");
        land(&key, failed("new file"), new, crate::address::Reach::Local);
        assert_eq!(kept().as_deref(), Some("new file"));
        forget(archive);
    }

    /// Queued fetches and dedicated download threads recheck authority on actual start.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn revoked_workers_send_nothing_and_callbacks_inherit_context() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        for kind in 0..2 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let url = format!("http://{}/held", listener.local_addr().unwrap());
            let live = Arc::new(AtomicBool::new(true));
            let first = Arc::new(AtomicBool::new(true));
            let (entered, entry) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let released = Mutex::new(released);
            let flag = live.clone();
            let still: Still = Arc::new(move || {
                if first.swap(false, SeqCst) {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                }
                flag.load(SeqCst)
            });
            let (done, result) = std::sync::mpsc::channel();
            let callback = Box::new(move |r: Result<Vec<u8>, String>| {
                assert!(check_still(&current_still()).is_err(), "a follow-on request inherits revocation");
                done.send(r).unwrap();
            });
            with_still(still, || match kind {
                0 => native::fetch(url, callback, &[]),
                _ => native::download(url, Box::new(move |r| callback(r.map_err(|e| e.message)))),
            });
            entry.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            live.store(false, SeqCst);
            release.send(()).unwrap();
            assert!(result.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap_err().contains("cancelled"));
            assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
            assert!(current_still().is_none());
        }
    }

    fn network_records(history: &rustgis_data::diagnostics::History, url: &str) -> Vec<rustgis_data::diagnostics::Record> {
        history.records().into_iter().filter(|record| record.network.as_ref().is_some_and(|network| network.url == url)).collect()
    }

    /// A range of more than 1 MiB is a big tile, which a slow server needs longer than a map
    /// tile's 30 seconds for (#2570): the workers read it with the agent that has the long wait.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_range_of_more_than_1_mib_is_read_with_the_long_timeout() {
        use crate::address::Reach;
        use std::time::Duration;
        let _turn = turn();
        let (short, long) = (Some(Duration::from_secs(30)), Some(super::LONG_READ));
        let wait = |url: &str, ceiling| native::worker_agent(url, ceiling).config().timeouts().global;
        for ceiling in [Reach::Local, Reach::Public] {
            for small in [
                "https://example.org/a.tif",
                "https://example.org/a.tif#rustgis-range=0-99",
                "https://example.org/a.tif#rustgis-range=0-1048575",
                "https://example.org/a.tif#rustgis-tail=2000000",
                "https://example.org/a.tif#rustgis-range=9-1",
                "https://example.org/a.tif#rustgis-range=x-y",
            ] {
                assert_eq!(wait(small, ceiling), short, "{small}");
            }
            for big in [
                "https://example.org/a.tif#rustgis-range=0-1048576",
                "https://example.org/a.tif#rustgis-range=5000000000-5003750013",
                "https://example.org/a.tif#rustgis-range=0-18446744073709551615",
            ] {
                assert_eq!(wait(big, ceiling), long, "{big}");
            }
        }
        let (local, public) = (
            native::worker_agent("https://example.org/a.tif", Reach::Local),
            native::worker_agent("https://example.org/a.tif", Reach::Public),
        );
        let (long_local, long_public) = (
            native::worker_agent("https://example.org/a.tif#rustgis-range=0-2097151", Reach::Local),
            native::worker_agent("https://example.org/a.tif#rustgis-range=0-2097151", Reach::Public),
        );
        let agents = [local, public, long_local, long_public];
        for (i, a) in agents.iter().enumerate() {
            for b in agents.iter().skip(i + 1) {
                assert!(!std::ptr::eq(*a, *b), "each pool has its own agent");
            }
        }
        assert!(std::ptr::eq(long_local, native::worker_agent("https://example.org/b.tif#rustgis-range=0-4194303", Reach::Local)));
    }

    /// A big range comes back through the real worker and the long agent, a small one through the
    /// short agent, from a server that sends its body in two pieces.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_big_range_from_a_server_that_sends_it_in_pieces_is_read() {
        use std::io::Write;
        let _turn = turn();
        for len in [1usize << 21, 20_000] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                assert!(request.to_ascii_lowercase().contains(&format!("range: bytes=0-{}", len - 1)), "{request}");
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/9999999\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n",
                    len - 1
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&vec![7u8; len / 2]).unwrap();
                stream.flush().unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200)); // test-wait: a server sending its body in pieces
                stream.write_all(&vec![7u8; len - len / 2]).unwrap();
            });
            let (tx, rx) = std::sync::mpsc::channel();
            native::fetch(format!("{base}/big.tif#rustgis-range=0-{}", len - 1), Box::new(move |result| tx.send(result).unwrap()), &[]);
            let bytes = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
            assert_eq!(bytes.len(), len);
            server.join().unwrap();
        }
    }

    /// Exercise the worker used for tiles, styles, services and remote data ranges, without
    /// replacing the process-wide browser fetcher (other tests may be using it).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_capture_background_failures_once() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, NetworkKind};
        let history = History::default();
        let _scope = history.enter();
        let base = serve(vec!["HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        let expected = format!("{base}/data.parquet");
        let (tx, rx) = std::sync::mpsc::channel();
        native::fetch(format!("{expected}#rustgis-range=20-39"), Box::new(move |result| tx.send(result).unwrap()), &[]);
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap_err(), "http status: 503");
        let records = network_records(&history, &expected);
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((&*network.method, network.status, network.kind), ("GET", Some(503), NetworkKind::Http));
        assert!(network.duration_ms.is_some());
        assert!(records[0].details.contains("bytes=20-39"));
        assert!(!network.url.contains("rustgis-range"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_interleaved_sessions_keep_their_requests_private() {
        let _turn = turn();
        use rustgis_data::diagnostics::History;
        use std::io::{BufRead, BufReader, Write};
        let first = History::default();
        let second = History::default();
        let unrelated = History::default();
        let timeout = std::time::Duration::from_secs(10);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let first_url = format!("http://{}/first-session", listener.local_addr().unwrap());
        let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            {
                let mut request = BufReader::new(&stream);
                let mut line = String::new();
                while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
            }
            arrived_tx.send(()).unwrap();
            release_rx.recv_timeout(timeout).unwrap();
            stream.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let (first_tx, first_rx) = std::sync::mpsc::channel();
        {
            let _scope = first.enter();
            native::fetch(first_url.clone(), Box::new(move |result| first_tx.send(result).unwrap()), &[]);
        }
        arrived_rx.recv_timeout(timeout).unwrap();

        let base = serve(vec!["HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        let second_url = format!("{base}/second-session");
        let (second_tx, second_rx) = std::sync::mpsc::channel();
        {
            let _scope = second.enter();
            native::download(second_url.clone(), Box::new(move |result| second_tx.send(result).unwrap()));
            assert_eq!(second_rx.recv_timeout(timeout).unwrap().unwrap_err().message, "http status: 403");
            // The first request finishes while another session owns this dispatch thread.
            release_tx.send(()).unwrap();
            assert_eq!(first_rx.recv_timeout(timeout).unwrap().unwrap_err(), "http status: 503");
        }
        server.join().unwrap();

        let base = serve(vec!["HTTP/1.1 404 Missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        let (unowned_tx, unowned_rx) = std::sync::mpsc::channel();
        native::fetch(format!("{base}/without-owner"), Box::new(move |result| unowned_tx.send(result).unwrap()), &[]);
        assert_eq!(unowned_rx.recv_timeout(timeout).unwrap().unwrap_err(), "http status: 404");

        let first_records = first.records();
        assert_eq!(first_records.len(), 1);
        assert_eq!(first_records[0].network.as_ref().unwrap().url, first_url);
        let second_records = second.records();
        assert_eq!(second_records.len(), 1);
        assert_eq!(second_records[0].network.as_ref().unwrap().url, second_url);
        assert!(unrelated.records().is_empty());
    }

    #[test]
    fn network_diagnostics_explicit_capture_outlives_dispatch_scope_not_owner() {
        let _turn = turn();
        use rustgis_data::diagnostics::History;
        let first = History::default();
        let second = History::default();
        let capture = {
            let _scope = first.enter();
            Capture::current()
        };
        let _scope = second.enter();
        let url = "https://diagnostics-browser.invalid/delayed-first-session";
        let diagnostics = RequestDiagnostics::with_capture(url, "GET", capture);
        diagnostics.failed(&Failure::new(url, "the browser couldn't reach it"));
        assert_eq!(network_records(&first, url).len(), 1);
        assert!(second.records().is_empty());

        let capture = {
            let closed = History::default();
            closed.capture()
        };
        RequestDiagnostics::with_capture(url, "GET", capture).failed(&Failure::new(url, "owner closed"));
        assert_eq!(network_records(&first, url).len(), 1);
        assert!(second.records().is_empty());
    }

    #[test]
    fn network_diagnostics_preserve_known_secret_address_failure_reasons() {
        use rustgis_data::diagnostics::{Filter, History};
        for url in [
            "https://diagnostics-secret.test/data?token=hidden",
            "https://diagnostics-secret.test/data?%2573ig=hidden unescaped hidden",
            "https://alice:hidden@diagnostics-secret.test/data#%256bey=hidden unescaped hidden",
        ] {
            let history = History::default();
            let _scope = history.enter();
            let mut diagnostics = RequestDiagnostics::new(url, "GET");
            diagnostics.answered(503);
            diagnostics.failed(&Failure::new(url, format!("{url}: HTTP 503 Service Unavailable")));
            let records = history.records();
            assert_eq!(records.len(), 1);
            assert!(records[0].message.contains("HTTP 503 Service Unavailable"), "{records:?}");
            assert_eq!(rustgis_data::diagnostics::redact(&records[0].message), records[0].message);
            let report = history.report(Filter::All);
            assert!(report.contains("HTTP 503 Service Unavailable"), "{report}");
            assert!(!report.contains("hidden") && !report.contains("alice"), "{report}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_redact_downloads_without_retaining_bodies() {
        let _turn = turn();
        use rustgis_data::diagnostics::History;
        let history = History::default();
        let _scope = history.enter();
        let secret_body = "private-response-body-do-not-store";
        let base = serve(vec![format!(
            "HTTP/1.1 403 Forbidden\r\nX-Request-Id: request-1155\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{secret_body}",
            secret_body.len()
        )]);
        let url = format!("{base}/download.json?token=private-query-token");
        let (tx, rx) = std::sync::mpsc::channel();
        native::download(download_address(&url, 1024), Box::new(move |result| tx.send(result).unwrap()));
        let failure = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap_err();
        // Preserve the existing detailed failure API; diagnostics deliberately excludes its excerpt.
        assert_eq!(failure.excerpt(), Some(secret_body));
        let records = network_records(&history, &format!("{base}/download.json"));
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert!(record.details.contains("request-1155"));
        let network = record.network.as_ref().unwrap();
        assert_eq!(network.status, Some(403));
        let retained = format!("{} {} {} {}", record.source, record.message, record.details, network.url);
        assert!(!retained.contains(secret_body));
        assert!(!retained.contains("private-query-token"));
        assert!(!retained.contains("rustgis-download"));

        let base = serve(vec!["HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        assert_eq!(native::post_with(&native::agent(), &format!("{base}/post"), "private-request-body").unwrap_err(), "http status: 500");
        let records = network_records(&history, &format!("{base}/post"));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].network.as_ref().unwrap().method, "POST");
        assert!(!records[0].details.contains("private-request-body"));

        let base = serve(vec!["HTTP/1.1 404 Missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        assert_eq!(native::head_with(&native::agent(), &format!("{base}/head")).unwrap_err(), "http status: 404");
        let records = network_records(&history, &format!("{base}/head"));
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((&*network.method, network.status), ("HEAD", Some(404)));

        let base = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into()]);
        let url = format!("{base}/successful.json");
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap(), b"{}");
        assert!(network_records(&history, &url).is_empty());
    }

    /// A map tile a server no longer has (410) is routine, as a missing one (404) is: noted once
    /// for the server, not recorded as a failure. A server error is still recorded.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_skip_gone_map_tiles_and_keep_server_errors() {
        let _turn = turn();
        let history = rustgis_data::diagnostics::History::default();
        let _scope = history.enter();
        let answer = |status: &str| format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let base = serve(vec![answer("410 Gone"), answer("500 Error")]);
        let gone = format!("{base}/tiles/0/0/0.png");
        assert_eq!(native::get(&native::agent(), &gone, TILE_OMIT).unwrap_err(), "http status: 410");
        let notes = network_records(&history, &gone);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].severity, rustgis_data::diagnostics::Severity::Warning, "a note, not a failure");
        let failed = format!("{base}/tiles/1/1/1.png");
        assert_eq!(native::get(&native::agent(), &failed, TILE_OMIT).unwrap_err(), "http status: 500");
        let records = network_records(&history, &failed);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].severity, rustgis_data::diagnostics::Severity::Error);
    }

    /// A credential header in a refusal is taken out by itself: the headers after it (which
    /// say who refused) are kept.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_keep_headers_after_a_credential_header() {
        let _turn = turn();
        let history = rustgis_data::diagnostics::History::default();
        let _scope = history.enter();
        let base = serve(vec![
            "HTTP/1.1 403 Forbidden\r\nWWW-Authenticate: Basic realm=\"private-realm\"\r\nRetry-After: 30\r\ncf-ray: 8a1-BOG\r\nX-Amzn-RequestId: amzn-1155\r\nX-Amz-Cf-Id: trace-1155\r\nX-Amzn-Waf-Action: block\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .into(),
        ]);
        let url = format!("{base}/refused");
        native::head_with(&native::agent(), &url).unwrap_err();
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        let details = &records[0].details;
        for kept in
            ["retry-after: 30", "cf-ray: 8a1-BOG", "x-amzn-requestid: amzn-1155", "x-amz-cf-id: trace-1155", "x-amzn-waf-action: block"]
        {
            assert!(details.contains(kept), "{kept} in {details:?}");
        }
        assert!(!details.contains("private-realm"), "{details:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_skip_routine_tile_404s_and_keep_other_statuses() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, Severity};
        let history = History::default();
        let _scope = history.enter();
        let not_found = "HTTP/1.1 404 Missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let missing = serve(vec![not_found.into(), not_found.into(), not_found.into(), not_found.into()]);
        // Tiles a server doesn't have are routine: not a network record each, but the omission
        // is said once, so a misconfigured source isn't silent.
        let url = format!("{missing}/tiles/0/0/0.png");
        assert_eq!(native::get(&native::agent(), &url, &[404]).unwrap_err(), "http status: 404");
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].severity, records[0].source.as_str()), (Severity::Warning, "Network"));
        // A style's or TileJSON's 404 is a real failure: its own record, and the omission is
        // not said twice.
        let url = format!("{missing}/style.json");
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap_err(), "http status: 404");
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1, "a JSON want's 404 is a real failure");
        assert_eq!(records[0].network.as_ref().unwrap().status, Some(404));
        // A later omitted 404 from that server adds nothing.
        let url = format!("{missing}/tiles/9/9/9.png");
        assert_eq!(native::get(&native::agent(), &url, &[404]).unwrap_err(), "http status: 404");
        assert!(network_records(&history, &url).is_empty());
        // Another server's omitted 404 is said too: a second misconfigured source isn't silent
        // because the first has spoken.
        let other = serve(vec![not_found.into(), not_found.into()]);
        let url = format!("{other}/tiles/0/0/0.png");
        assert_eq!(native::get(&native::agent(), &url, &[404]).unwrap_err(), "http status: 404");
        assert_eq!(network_records(&history, &url).len(), 1, "each server's omission is said");
        // After Clear, that server is said again.
        history.clear();
        let url = format!("{other}/tiles/1/1/1.png");
        assert_eq!(native::get(&native::agent(), &url, &[404]).unwrap_err(), "http status: 404");
        assert_eq!(network_records(&history, &url).len(), 1, "cleared history says it again");
        // A refusal that is not a missing tile is kept.
        let base = serve(vec!["HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        let url = format!("{base}/tiles/0/0/0.png");
        assert_eq!(native::get(&native::agent(), &url, &[404]).unwrap_err(), "http status: 503");
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].network.as_ref().unwrap().status, Some(503));
        // One that says when to ask again: its wait goes with the status, read back as the wait.
        let wait = "HTTP/1.1 503 Unavailable\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let base = serve(vec![wait.into()]);
        let e = native::get(&native::agent(), &format!("{base}/tiles/0/0/0.png"), &[404]).unwrap_err();
        assert_eq!(e, "http status: 503 (retry after 30 s)");
        assert_eq!((http_status(&e), retry_wait(&e, RETRY)), (Some(503), Duration::from_secs(30)));
        // A download's absence names the address asked for, not the module's markers.
        let base = serve(vec![not_found.into()]);
        let url = format!("{base}/data.zarr/zarr.json");
        native::get(&native::download_agent(std::time::Duration::from_secs(10)), &download_address(&url, 64), &[404]).unwrap_err();
        let report = history.report(rustgis_data::diagnostics::Filter::All);
        assert!(!report.contains("rustgis-download"), "{report}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_keep_observed_status_on_blocking_body_failure() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, NetworkKind};
        let history = History::default();
        let _scope = history.enter();
        let base = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".into()]);
        let url = format!("{base}/large.bin?key=private-download-key");
        assert_eq!(download_blocking_limited(&url, 3).unwrap_err(), "larger than 3 bytes");
        let records = network_records(&history, &format!("{base}/large.bin"));
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((network.status, network.kind), (Some(200), NetworkKind::Other));
        assert!(network.duration_ms.is_some());
        assert!(!network.url.contains("private-download-key"));
    }

    /// A connection refused and a request past its time limit keep their cause, both in the
    /// network history and for a remote read's error (#4972); a server's refusal has no
    /// network cause.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn network_diagnostics_preserve_connection_and_timeout_causes() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, NetworkKind};
        use rustgis_data::source::remote::Transport;
        let history = History::default();
        let _scope = history.enter();
        let cause = |agent: &ureq::Agent, url: &str| {
            native::fetch_answer(agent, url, crate::address::Reach::Local, false, &[]).unwrap_err().reason.transport()
        };
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let url = format!("http://{closed}/connection-refused-1155");
        assert_eq!(cause(&native::agent(), &url), Some(Transport::Unreachable));
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((network.status, network.kind), (None, NetworkKind::Connection));
        assert!(network.duration_ms.is_some());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/timeout-1155", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
            drop(stream);
        });
        assert_eq!(cause(&native::download_agent(std::time::Duration::from_millis(40)), &url), Some(Transport::Timeout));
        tx.send(()).unwrap();
        server.join().unwrap();
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((network.status, network.kind), (None, NetworkKind::Timeout));
        assert!(network.duration_ms.is_some_and(|duration| duration >= 1));

        let base = serve_bytes(vec![refusal("404 Not Found", "", b"")]);
        assert_eq!(cause(&native::agent(), &format!("{base}/missing-4972")), None);

        // A time limit the OS reports as an I/O error is a time-out too, not an unreachable server.
        let timed_out = native::unanswered(ureq::Error::Io(std::io::ErrorKind::TimedOut.into()), Some("https://example.com/"));
        assert_eq!(timed_out.reason.transport(), Some(Transport::Timeout));
        assert!(timed_out.coded_text().starts_with("[error.network-timeout] "), "{}", timed_out.coded_text());
    }

    /// A whole download its caller keeps as text (`download_blocking`, the `download*` callbacks)
    /// leads with the network code when the transport knows the cause, the transport's words
    /// after it; the history keeps its kind, and a server's refusal stays uncoded (#4972).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_whole_download_kept_as_text_leads_with_its_network_code() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, NetworkKind};
        use rustgis_data::error::ErrorCode;
        let history = History::default();
        let _scope = history.enter();
        let kinds = || history.records().iter().filter_map(|r| r.network.as_ref().map(|n| n.kind)).collect::<Vec<_>>();

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let e = download_blocking(&format!("http://{closed}/parcels-4972.fgb")).unwrap_err();
        let failure = rustgis_data::error::Fail::from_legacy(e.as_str());
        assert_eq!(failure.code(), Some(ErrorCode::NetworkUnreachable), "{e}");
        let words = failure.body();
        assert!(!words.is_empty() && ErrorCode::from_message(words).is_none(), "{e}");
        assert_eq!(kinds(), [NetworkKind::Connection]);

        // Off the frame, on the download's own thread, with a time limit a held connection reaches.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let held = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = rx.recv_timeout(std::time::Duration::from_secs(10));
            drop(stream);
        });
        let (sent, landed) = std::sync::mpsc::channel();
        download_within(
            &format!("http://{held}/parcels-4972.fgb"),
            MAX_DOWNLOAD,
            std::time::Duration::from_millis(40),
            Box::new(move |r| sent.send(r).unwrap()),
        );
        let e = landed.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap_err();
        tx.send(()).unwrap();
        // Unblocks the accept if the client gave up before it connected; refused once it's gone.
        let _ = std::net::TcpStream::connect(held);
        server.join().unwrap();
        assert!(e.starts_with("[error.network-timeout] ") && ErrorCode::from_message(&e) == Some(ErrorCode::NetworkTimeout), "{e}");
        assert_eq!(kinds(), [NetworkKind::Connection, NetworkKind::Timeout]);

        let base = serve_bytes(vec![refusal("404 Not Found", "", b"")]);
        assert_eq!(download_blocking(&format!("{base}/missing-4972.fgb")).unwrap_err(), "http status: 404");
    }

    /// A POST that can't connect leads its error with the transport's network code, as a download
    /// does (#4972); a refused POST keeps its status, uncoded, word for word.
    #[test]
    fn a_post_that_cannot_connect_leads_with_its_network_code() {
        let _turn = turn();
        use rustgis_data::error::ErrorCode;
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let e = post_json_named_blocking_with_origin(&format!("http://{closed}/search"), "{}").unwrap_err();
        let failure = rustgis_data::error::Fail::from_legacy(e.as_str());
        assert_eq!(failure.code(), Some(ErrorCode::NetworkUnreachable), "{e}");
        let words = failure.body();
        assert!(!words.is_empty() && ErrorCode::from_message(words).is_none(), "{e}");
        let e = post_named_blocking(&format!("http://{closed}/apply"), Body::Json("{}"), std::time::Duration::from_secs(5)).unwrap_err();
        assert!(e.starts_with("[error.network-unreachable] "), "{e}");

        let base = serve_bytes(vec![refusal("404 Not Found", "", b"")]);
        let e = post_blocking_within(&format!("{base}/missing"), &Post::json("{}".into()), std::time::Duration::from_secs(5), false);
        assert_eq!(e.unwrap_err(), "http status: 404");
    }

    /// Accepts one TCP connection within 10 s so a test server never hangs if a client fails early.
    #[cfg(not(target_arch = "wasm32"))]
    fn accept_within(listener: &std::net::TcpListener) -> std::net::TcpStream {
        listener.set_nonblocking(true).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: a non-blocking accept, polled
                }
                Err(e) => panic!("no client connected: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        stream
    }

    /// A local server that accepts one connection and answers the TLS ClientHello with a fatal
    /// `handshake_failure` alert record (#3891).
    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_handshake_refusal() -> (std::net::SocketAddr, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut stream = accept_within(&listener);
            let mut hello = [0u8; 16 << 10];
            let _ = stream.read(&mut hello);
            // An alert record (TLS 1.2): fatal, handshake_failure.
            stream.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]).unwrap();
            // Read on until the client closes, so unread bytes don't reset the connection first.
            while matches!(stream.read(&mut hello), Ok(n) if n > 0) {}
        });
        (at, server)
    }

    /// A server that ends the TLS handshake with a fatal `handshake_failure` alert, as one that
    /// accepts only RSA key exchange answers rustls (#3891): the download names its host and what
    /// happened, keeps ureq's words after it and its network code before it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_handshake_names_the_host() {
        let _turn = turn();
        let (at, server) = spawn_handshake_refusal();
        let e = download_blocking(&format!("https://{at}/parcels-3891.fgb")).unwrap_err();
        server.join().unwrap();
        let expected = format!(
            "[error.network-unreachable] {at} refused the secure connection RustGIS offers. It may accept only older \
             TLS settings, such as RSA key exchange, which RustGIS's TLS doesn't support, or it may require a client \
             certificate; the web app, which connects through the browser's TLS, may reach it. Details: io: received \
             fatal alert: HandshakeFailure"
        );
        assert_eq!(e, expected);
    }

    /// A redirect to a different host after a credentialed hop (URL secret or revoked login) omits
    /// the server-chosen redirect host from both the returned TLS refusal and network history,
    /// while an anonymous redirect still names the refusing host (#3891).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_handshake_after_credentialed_redirect_hides_the_redirect_host() {
        use crate::failure::Reason;
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Capture, Filter, History};
        use std::io::Write;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let _turn = turn();

        // GET with a URL secret redirecting to a different host that refuses the handshake.
        let (tls_at, tls_server) = spawn_handshake_refusal();
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: https://{tls_at}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let base = serve_bytes(vec![redirect.into_bytes()]);
        let history = History::default();
        let _scope = history.enter();
        let failure = native::get_detailed(&native::agent(), &format!("{base}/start?api_key=secret-3891")).unwrap_err();
        tls_server.join().unwrap();
        let recorded = format!("{failure:?}\n{}", history.report(Filter::All));
        assert!(failure.message.starts_with("The server refused the secure connection RustGIS offers."), "{failure:?}");
        assert!(!recorded.contains(&tls_at.to_string()), "redirect host leaked into failure or diagnostics: {recorded}");

        // HEAD with a login revoked while the redirected TLS handshake is in flight.
        let (received_tx, received_rx) = channel();
        let (release_tx, release_rx) = channel();
        let tls_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let tls_at = tls_listener.local_addr().unwrap();
        let tls_server = std::thread::spawn(move || {
            use std::io::Read;
            let mut stream = accept_within(&tls_listener);
            let mut hello = [0u8; 16 << 10];
            let _ = stream.read(&mut hello);
            received_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            stream.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]).unwrap();
            while matches!(stream.read(&mut hello), Ok(n) if n > 0) {}
        });
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: https://{tls_at}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let head_base = serve_bytes(vec![redirect.into_bytes()]);
        let binding = logins::activate(&head_base, "head-tls-redirect", Method::Header("X-Key".into()), "secret-head-3891", true).unwrap();
        let url = logins::bind(&binding, &format!("{head_base}/start")).unwrap();
        let head_history = History::default();
        let _head_scope = head_history.enter();
        let capture = Capture::current();
        let worker = std::thread::spawn(move || {
            let _scope = capture.enter();
            native::head_with(&native::agent(), &url)
        });
        received_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(logins::deactivate(&binding));
        release_tx.send(()).unwrap();
        let err = worker.join().unwrap().unwrap_err();
        tls_server.join().unwrap();
        let head_recorded = format!("{err}\n{}", head_history.report(Filter::All));
        assert!(err.starts_with("The server refused the secure connection RustGIS offers."), "{err}");
        assert!(!head_recorded.contains(&tls_at.to_string()), "redirect host leaked into HEAD failure or diagnostics: {head_recorded}");

        // Anonymous GET redirecting to a different host still names the refusing redirect host.
        let (tls_at, tls_server) = spawn_handshake_refusal();
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: https://{tls_at}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let anon_base = serve_bytes(vec![redirect.into_bytes()]);
        let failure = native::get_detailed(&native::agent(), &format!("{anon_base}/public")).unwrap_err();
        tls_server.join().unwrap();
        assert!(failure.message.starts_with(&format!("{tls_at} refused the secure connection RustGIS offers.")), "{failure:?}");

        // Non-alert errors on a hidden redirect hop (resolver refusal, certificate name mismatch,
        // timeout) also withhold the redirected host while preserving their failure reason.
        let resolver_err = || {
            ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "secret-hop.example resolves to this computer or the local network, which isn't fetched from here",
            ))
        };
        let hidden_resolver = native::unanswered(resolver_err(), None);
        assert_eq!(
            (hidden_resolver.message.as_str(), hidden_resolver.reason),
            ("redirect destination is not allowed: resolves to this computer or the local network", Reason::Other)
        );
        assert!(crate::address::is_refusal(&hidden_resolver.message));
        assert!(!hidden_resolver.message.contains("secret-hop.example"));
        assert!(native::unanswered(resolver_err(), Some("https://secret-hop.example/")).message.contains("secret-hop.example"));

        let cert_err = ureq::Error::Io(std::io::Error::other("certificate not valid for name \"secret-hop.example\""));
        let hidden_cert = native::unanswered(cert_err, None);
        assert_eq!((hidden_cert.message.as_str(), hidden_cert.reason), ("redirect destination could not be reached", Reason::Unreachable));

        let hidden_timeout = native::unanswered(ureq::Error::Io(std::io::ErrorKind::TimedOut.into()), None);
        assert_eq!((hidden_timeout.message.as_str(), hidden_timeout.reason), ("redirect destination timed out", Reason::Timeout));
    }

    /// A local read (a PMTiles archive's part on disk) that fails is not network traffic: the
    /// history keeps no record of it.
    #[test]
    fn network_diagnostics_skip_failed_local_reads() {
        let _turn = turn();
        let history = rustgis_data::diagnostics::History::default();
        let _scope = history.enter();
        native::get(&native::agent(), "local-file:/nonexistent-1155.pmtiles", &[]).unwrap_err();
        assert!(history.records().is_empty(), "{:?}", history.records());
    }

    #[test]
    fn network_diagnostics_ignore_cancellation_and_keep_browser_causes_truthful() {
        let _turn = turn();
        use rustgis_data::diagnostics::{History, NetworkKind};
        let history = History::default();
        let _scope = history.enter();
        let url = "https://diagnostics-browser.invalid/opaque-1155";
        let diagnostics = RequestDiagnostics::new(url, "GET");
        diagnostics.failed(&Failure::new(url, DROPPED));
        assert!(network_records(&history, url).is_empty());
        // Nor is a download's Cancel during its read.
        diagnostics.failed(&Failure::new(url, CANCELLED_READ));
        assert!(network_records(&history, url).is_empty());
        diagnostics.failed(&Failure::new(url, "the browser couldn't reach it"));
        let records = network_records(&history, url);
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((network.status, network.kind), (None, NetworkKind::Other));
        let url = "https://diagnostics-browser.invalid/stall-1155";
        let mut diagnostics = RequestDiagnostics::new(url, "GET");
        diagnostics.answered(200);
        diagnostics.timed_out();
        diagnostics.failed(&Failure::new(url, "nothing came in 30 seconds"));
        let records = network_records(&history, url);
        assert_eq!(records.len(), 1);
        let network = records[0].network.as_ref().unwrap();
        assert_eq!((network.status, network.kind), (Some(200), NetworkKind::Timeout));
    }

    /// A name for this computer is refused for a public download: as written by the public check
    /// (a document's address can't point into the local network), or where it resolves.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn public_downloads_refuse_names_that_resolve_locally() {
        let _turn = turn();
        let err = download_public_within("http://localhost:9/doc.json", 1024, std::time::Duration::from_secs(5)).unwrap_err();
        assert!(
            err.contains("resolves to this computer or the local network") || err.contains("can't point into the local network"),
            "{err}"
        );
    }

    /// The same off the frame ([`download_public_limited`] without a fetcher installed, called
    /// directly: other tests here install theirs): one that resolves locally is refused there.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn public_downloads_off_the_frame_refuse_names_that_resolve_locally() {
        let _turn = turn();
        let (tx, rx) = std::sync::mpsc::channel();
        let url = download_address("http://localhost:9/picture.png", 1024);
        native::download_public_within(url, std::time::Duration::from_secs(5), &[], Box::new(move |r| drop(tx.send(r))));
        let err = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap_err().message;
        assert!(
            err.contains("resolves to this computer or the local network") || err.contains("can't point into the local network"),
            "{err}"
        );
    }

    /// A public download asked for by a request that has since ended sends nothing, as any
    /// download off the frame doesn't.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn public_downloads_off_the_frame_send_nothing_once_their_request_ended() {
        let (tx, rx) = std::sync::mpsc::channel();
        let url = download_address("https://example.org/picture.png", 1024);
        with_still(Arc::new(|| false), || {
            native::download_public_within(url, std::time::Duration::from_secs(5), &[], Box::new(move |r| drop(tx.send(r))));
        });
        let err = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap_err().message;
        assert!(err.contains("cancelled before it was sent"), "{err}");
    }

    /// An installed fetcher (the browser's) is handed the internet-only ceiling for a public
    /// download, and an answer that came from the local network is refused.
    #[test]
    fn public_downloads_through_a_fetcher_keep_the_public_ceiling() {
        use crate::address::{Origin, Reach};
        let _turn = turn();
        let ceilings = Arc::new(Mutex::new(Vec::new()));
        let sent = ceilings.clone();
        set_fetcher_with_origin(move |_, ceiling, done, _| {
            sent.lock().unwrap().push(ceiling);
            done(Ok(Fetched {
                validators: Default::default(),
                bytes: vec![1],
                origin: Origin { url: "https://pictures.example/a.png".into(), reach: Reach::Local },
            }));
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let public = tx.clone();
        download_public_limited("https://pictures.example/a.png", 1024, Box::new(move |r| drop(public.send(r))));
        let err = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap_err();
        assert!(err.contains("exceeds its request's network reach"), "{err}");
        download_limited("https://pictures.example/a.png", 1024, Box::new(move |r| drop(tx.send(r))));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap(), vec![1]);
        assert_eq!(*ceilings.lock().unwrap(), [Reach::Public, Reach::Local]);
    }

    /// A picture for the pop-up is given up in the browser when it stalls, as a tile is, and so is
    /// a part of a file read in place; a whole download the user named, with or without a smaller
    /// budget, is not.
    #[test]
    fn only_downloads_the_user_named_wait_out_a_stall() {
        use crate::address::Reach;
        let _turn = turn();
        let handed = Arc::new(Mutex::new(Vec::new()));
        let sent = handed.clone();
        set_fetcher_with_origin(move |url, ceiling, done, omit| {
            sent.lock().unwrap().push((gives_up_when_stalled(&url, ceiling), split_download_limit(&url).1, ceiling, omit));
            done(Err("not fetched".into()));
        });
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let answered = || -> Done {
            let tx = tx.clone();
            Box::new(move |_| {
                let _ = tx.send(());
            })
        };
        let url = "https://pictures.example/a.png";
        download_public_limited(url, 1024, answered());
        download_limited(url, 1024, answered());
        download(url, answered());
        let tx = tx.clone();
        fetch_tile_sample(
            url,
            Box::new(move |_| {
                let _ = tx.send(());
            }),
        );
        for _ in 0..4 {
            rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        }
        assert_eq!(
            *handed.lock().unwrap(),
            [
                (true, Some(1024), Reach::Public, &[][..]),
                (false, Some(1024), Reach::Local, &[][..]),
                (false, Some(MAX_DOWNLOAD), Reach::Local, &[][..]),
                (true, Some(MAX_BYTES), Reach::Local, &[404][..]),
            ]
        );
        assert!(gives_up_when_stalled("https://tiles.example/1/2/3.png", crate::address::Reach::Local));
        // A part of a file read in place is given up; the whole file the user named is not.
        let file = "https://data.example/t.parquet";
        for part in [format!("{DOWNLOAD}{file}{RANGE}0-99"), format!("{DOWNLOAD}{file}{TAIL}8")] {
            assert!(gives_up_when_stalled(&part, Reach::Local), "{part}");
        }
        assert!(!gives_up_when_stalled(&format!("{DOWNLOAD}{file}"), Reach::Local));
    }

    #[test]
    fn announced_tiff_header_lengths() {
        assert_eq!(tiff_header_length(" 16384 "), Some(16384));
        assert!(accepts_byte_ranges("bytes") && accepts_byte_ranges("none, Bytes") && !accepts_byte_ranges("none"));
        for bad in ["", "0", "-5", "12kb", "18446744073709551616"] {
            assert_eq!(tiff_header_length(bad), None, "{bad}");
        }
    }

    #[test]
    fn download_markers_preserve_addresses_and_budgets() {
        let url = "https://example.org/items?token=a%2Fb&key=x:x";
        assert_eq!(split_download_limit(url), (url, None));
        assert_eq!(split_download_limit(&format!("{DOWNLOAD}{url}")), (url, Some(MAX_DOWNLOAD)));
        assert_eq!(split_download_limit(&format!("{LIMITED_DOWNLOAD}17:{url}")), (url, Some(17)));
        assert_eq!(split_download_limit(&format!("{LIMITED_DOWNLOAD}0:{url}")), (url, Some(0)));
        assert_eq!(split_download_limit(&format!("{LIMITED_DOWNLOAD}{}:{url}", usize::MAX)), (url, Some(MAX_DOWNLOAD)));
        assert_eq!(split_download(&format!("{LIMITED_DOWNLOAD}17:{url}")), (url, true));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn downloads_stop_at_the_callers_budget() {
        let _turn = turn();
        for framing in ["Content-Length: 4\r\n", "", "Transfer-Encoding: chunked\r\n"] {
            let body = if framing.starts_with("Transfer") { "4\r\ntile\r\n0\r\n\r\n" } else { "tile" };
            for (limit, ok) in [(0, false), (3, false), (4, true), (5, true)] {
                let base = serve(vec![format!("HTTP/1.1 200 OK\r\n{framing}Connection: close\r\n\r\n{body}")]);
                let result = download_blocking_limited(&base, limit);
                assert_eq!(result.is_ok(), ok, "{framing}, {limit}: {result:?}");
                if ok {
                    assert_eq!(result.unwrap(), b"tile");
                }
            }
        }
        // A server promising a huge body but sending only budget + 1 bytes must fail now,
        // not try to read the promised body (which would yield an unexpected EOF).
        let base = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\nConnection: close\r\n\r\ntile".into()]);
        assert!(download_blocking_limited(&base, 3).unwrap_err().contains("larger than"));
    }

    /// What [`download_blocking_into`] gives `url` with `cap`: the bytes it wrote to a sink that
    /// notes each write, and its answer.
    #[cfg(not(target_arch = "wasm32"))]
    fn saved(url: &str, cap: u64) -> (Vec<usize>, Vec<u8>, Result<u64, String>) {
        struct Sink(Vec<usize>, Vec<u8>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.push(buf.len());
                self.1.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut sink = Sink(Vec::new(), Vec::new());
        let answer = download_blocking_into(url, cap, std::time::Duration::from_secs(10), crate::address::Reach::Local, &mut sink);
        (sink.0, sink.1, answer)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn answer_of(body: &[u8]) -> Vec<u8> {
        let mut r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
        r.extend_from_slice(body);
        r
    }

    /// A body bigger than a chunk reaches the sink in pieces, whole and in order, past what memory-bound
    /// downloads take of a cap they were given.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_writes_a_body_in_chunks() {
        let _turn = turn();
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let (writes, got, answer) = saved(&serve_bytes(vec![answer_of(&body)]), 1 << 30);
        assert_eq!(answer, Ok(body.len() as u64));
        assert_eq!(got, body);
        assert!(writes.len() >= 3 && writes.iter().all(|n| *n <= 64 << 10), "{writes:?}");
        // A cap beyond the 512 MiB of a download held in memory is taken as given.
        let (_, got, answer) = saved(&serve_bytes(vec![answer_of(b"abc")]), 1 << 40);
        assert_eq!((got.as_slice(), answer), (&b"abc"[..], Ok(3)));
    }

    /// A body past the cap is refused: at once, writing nothing, when its length says so; as it is
    /// read when it doesn't say; and counting what a compressed body expands to.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_refuses_a_body_past_its_cap() {
        let _turn = turn();
        let (writes, _, answer) = saved(&serve_bytes(vec![answer_of(b"abcd")]), 3);
        assert_eq!(answer, Err("larger than 3 bytes".into()));
        assert!(writes.is_empty(), "{writes:?}");
        assert_eq!(saved(&serve_bytes(vec![answer_of(b"abc")]), 3).2, Ok(3));
        assert_eq!(saved(&serve_bytes(vec![answer_of(b"")]), 3).2, Ok(0));
        // No length: read to its end, including bodies well past the reader's cap + 2 limit.
        let open = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcd".to_vec();
        assert_eq!(saved(&serve_bytes(vec![open.clone()]), 3).2, Err("larger than 3 bytes".into()));
        assert_eq!(saved(&serve_bytes(vec![open]), 4).2, Ok(4));
        let mut long_open = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
        long_open.extend_from_slice(&[b'z'; 100]);
        assert_eq!(saved(&serve_bytes(vec![long_open]), 3).2, Err("larger than 3 bytes".into()));
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\na\r\n0123456789\r\n0\r\n\r\n".to_vec();
        assert_eq!(saved(&serve_bytes(vec![chunked]), 3).2, Err("larger than 3 bytes".into()));
        // A body a few bytes long that expands to 4096.
        let data = vec![b'x'; 4096];
        let zip = rustgis_data::zip::write(&[("body".into(), data.clone())]).unwrap();
        let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
        gzip.extend(miniz_oxide::deflate::compress_to_vec(&data, 6));
        gzip.extend_from_slice(&zip[14..18]);
        gzip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", gzip.len())
                .into_bytes();
        response.extend_from_slice(&gzip);
        assert_eq!(saved(&serve_bytes(vec![response.clone()]), 64).2, Err("larger than 64 bytes".into()));
        let (_, got, answer) = saved(&serve_bytes(vec![response]), 4096);
        assert_eq!((got, answer), (data, Ok(4096)));
    }

    /// A body that ends before its length, and a sink that can't take it, are failures.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_fails_on_a_short_body_and_on_a_full_sink() {
        let _turn = turn();
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabcd".to_vec();
        assert!(saved(&serve_bytes(vec![short]), 100).2.is_err());
        struct Full;
        impl std::io::Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("no room"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let url = serve_bytes(vec![answer_of(b"abc")]);
        let why = download_blocking_into(&url, 100, std::time::Duration::from_secs(10), crate::address::Reach::Local, &mut Full);
        assert!(why.is_err_and(|e| e.contains("no room")));
    }

    /// An unsolicited HTTP 206 Partial Content response is refused and writes nothing, so a
    /// partial answer is never saved as a whole file.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_refuses_an_unsolicited_partial_response() {
        let _turn = turn();
        let partial =
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd".to_vec();
        let (writes, _, answer) = saved(&serve_bytes(vec![partial]), 100);
        assert!(answer.is_err_and(|e| e.contains("HTTP 206")));
        assert!(writes.is_empty(), "{writes:?}");
    }

    /// A range or tail address passed to [`download_blocking_into`] is refused before response
    /// handling, even when the server answers HTTP 204.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_refuses_range_and_tail_even_on_204() {
        let _turn = turn();
        let empty = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec();
        let base = serve_bytes(vec![empty.clone(), empty]);
        let range_url = format!("{base}{RANGE}0-3");
        let tail_url = format!("{base}{TAIL}4");
        assert_eq!(saved(&range_url, 100).2, Err("a download kept on disk is of the whole file".into()));
        assert_eq!(saved(&tail_url, 100).2, Err("a download kept on disk is of the whole file".into()));
    }

    /// An interrupted read (`EINTR`) in `save_body` is retried rather than failing the download.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn save_body_retries_interrupted_reads() {
        struct Flaky(u8);
        impl std::io::Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "signal")),
                    2 => {
                        let data = b"hello";
                        let n = data.len().min(buf.len());
                        buf[..n].copy_from_slice(&data[..n]);
                        Ok(n)
                    }
                    _ => Ok(0),
                }
            }
        }
        let mut out = Vec::new();
        let mut sink = native::Sink { out: &mut out, cap: 64 };
        native::save_body(Flaky(0), Some(5), &mut sink, &|e| Failure::from(e.to_string())).unwrap();
        assert_eq!(out, b"hello");
    }

    /// Cancel is looked at before each chunk: a run stopped before the first writes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_into_stops_when_cancelled() {
        struct Stopped;
        impl rustgis_data::progress::Probe for Stopped {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let _turn = turn();
        let url = serve_bytes(vec![answer_of(b"abc")]);
        let installed = rustgis_data::progress::install(Some(std::sync::Arc::new(Stopped)));
        let (writes, _, answer) = saved(&url, 100);
        drop(installed);
        assert!(answer.is_err_and(|e| e.contains(CANCELLED_READ)));
        assert!(writes.is_empty(), "{writes:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_budget_also_bounds_decompressed_bytes() {
        let _turn = turn();
        let data = vec![b'x'; 4096];
        // The ZIP writer supplies the CRC-32 for a valid, generated gzip trailer.
        let zip = rustgis_data::zip::write(&[("body".into(), data.clone())]).unwrap();
        let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
        gzip.extend(miniz_oxide::deflate::compress_to_vec(&data, 6));
        gzip.extend_from_slice(&zip[14..18]);
        gzip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        assert!(gzip.len() < 64);
        for limit in [64, data.len()] {
            let mut response =
                format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", gzip.len())
                    .into_bytes();
            response.extend_from_slice(&gzip);
            let result = download_blocking_limited(&serve_bytes(vec![response]), limit);
            if limit == data.len() {
                assert_eq!(result.unwrap(), data);
            } else {
                assert_eq!(result.unwrap_err(), "larger than 64 bytes");
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_etag_keeps_opaque_octets() {
        let _turn = turn();
        let response = b"HTTP/1.1 200 OK\r\nETag: \"\x80\xff\"\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_vec();
        let fetched = download_blocking_with_origin(&serve_bytes(vec![response])).unwrap();
        assert_eq!(fetched.validators.etag.as_deref(), Some("\"\u{80}\u{ff}\""));
    }

    #[test]
    fn http_statuses_from_whole_messages() {
        assert_eq!(http_status("http status: 404"), Some(404));
        assert_eq!(http_status("HTTP 403"), Some(403));
        assert_eq!(http_status("HTTP 500"), Some(500));
        // A number inside another message is not a status.
        assert_eq!(http_status("https://x.org/404/a.zarr: timed out"), None);
        assert_eq!(http_status("HTTP 4040"), None);
        assert_eq!(http_status("io: connection reset (read 404 bytes)"), None);
        // With how long the server asked to be left: the status, and the wait.
        assert_eq!(http_status("http status: 503 (retry after 30 s)"), Some(503));
        assert_eq!(http_status("HTTP 429 (retry after 2 s)"), Some(429));
        assert_eq!(http_status("HTTP 429 (something else)"), None);
        assert_eq!(retry_after("http status: 503 (retry after 30 s)"), Some(Duration::from_secs(30)));
        assert_eq!(retry_after("http status: 503"), None);
        assert_eq!(retry_after("x (retry after 18446744073709551615 s)"), Some(Duration::from_secs(3600)), "bounded, never overflowing");
        assert_eq!(retry_after("x (retry after 0 s)"), Some(Duration::from_secs(1)));
        assert_eq!(retry_wait("HTTP 429 (retry after 2 s)", RETRY), Duration::from_secs(2));
        assert_eq!(retry_wait("http status: 500", RETRY), RETRY);
    }

    /// A read that fails again waits twice as long each time, within the hour: a file that never
    /// reads isn't asked for every minute all session.
    #[test]
    fn a_read_that_fails_again_waits_longer_each_time() {
        let minute = Duration::from_secs(60);
        assert_eq!(backoff(minute, 0), minute);
        assert_eq!(backoff(minute, 1), minute);
        assert_eq!(backoff(minute, 2), Duration::from_secs(120));
        assert_eq!(backoff(minute, 3), Duration::from_secs(240));
        assert_eq!(backoff(minute, 7), Duration::from_secs(3600), "within the hour");
        assert_eq!(backoff(minute, u32::MAX), Duration::from_secs(3600), "bounded, never overflowing");
        // A server's own wait is doubled the same way, within the hour.
        assert_eq!(backoff(Duration::from_secs(1), 2), Duration::from_secs(2));
        assert_eq!(backoff(Duration::from_secs(3600), 2), Duration::from_secs(3600));
    }

    /// A tile its server refused saying when to come back (429 or 503 with `Retry-After`) has the
    /// map asked to draw again then, from the gate, on each draw while it waits (the alarm is
    /// one-shot, and another may have fired since; the failure arms it first). The alarm is the
    /// earliest pending one, read here as the map reads it. The entry is stored as a failed fetch
    /// stores it: the fetcher is one for the process, and another test's may be in.
    #[test]
    fn a_tile_refused_with_retry_after_has_the_map_drawn_again_then() {
        // Its turn at the cache (the entry is planted in it, and another test's clearing would
        // drop it) and at the alarms.
        let _turn = super::turn();
        let _alarm = super::alarm_turn();
        let within = |secs: u64| super::next_alarm().is_some_and(|d| d <= Duration::from_secs(secs));
        let url = "test://cache/busy.json";
        store(url, Entry::Failed("http status: 503 (retry after 2 s)".into(), Instant::now()));
        super::clear_alarms();
        let State::Failed(e) = get(url, Want::Json) else { panic!("not failed") };
        assert!(e.contains("retry after 2 s"), "{e}");
        assert!(within(2), "no alarm on a draw while waiting: {:?}", super::next_alarm());
        // Again on the next draw: the alarm fired (or was consumed) before the wait was over.
        super::clear_alarms();
        assert!(matches!(get(url, Want::Json), State::Failed(_)));
        assert!(within(2), "not armed again: {:?}", super::next_alarm());
    }

    /// A read that failed asks the map to draw again when it may be tried: the generation goes up
    /// once that time has come.
    #[test]
    fn the_map_draws_again_when_a_wait_is_over() {
        let _alarm = super::alarm_turn();
        let before = generation();
        notify_at(Instant::now() + Duration::from_millis(20));
        std::thread::sleep(std::time::Duration::from_millis(40)); // test-wait: cross the scheduled redraw alarm deadline
        assert!(generation() > before);
    }

    /// Every wait asked for has the map drawn again when it is over, not the earliest alone: the
    /// draw when the earlier is over may not ask for the later again (a style kept whole while
    /// its elevation source waits), so the later is kept, and the app asked for it then.
    #[test]
    fn a_later_wait_isnt_lost_behind_an_earlier_one() {
        let mut alarms = std::collections::BTreeSet::from([20, 150]);
        assert_eq!(super::take_due(&mut alarms, 10), (false, Some(20)));
        assert_eq!(super::take_due(&mut alarms, 50), (true, Some(150)), "rearm the later wait after the first expires");
        assert_eq!(super::take_due(&mut alarms, 100), (false, Some(150)));
        assert_eq!(super::take_due(&mut alarms, 200), (true, None));
        assert_eq!(super::take_due(&mut alarms, 300), (false, None), "expired deadlines are consumed once");
        let mut delayed = std::collections::BTreeSet::from([20, 150]);
        assert_eq!(super::take_due(&mut delayed, 200), (true, None), "a delayed poll correctly consumes both waits");
    }

    /// A draw before a wait is over asks the app for it again: the app's request lasts one frame,
    /// and a draw since (the pointer moved) used it up.
    #[test]
    fn a_draw_before_a_wait_is_over_asks_for_it_again() {
        let _alarm = super::alarm_turn();
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let noted = asked.clone();
        super::set_alarm(move |after| noted.lock().unwrap_or_else(|e| e.into_inner()).push(after));
        super::clear_alarms();
        notify_at(Instant::now() + Duration::from_millis(300));
        asked.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let _ = generation();
        let again = asked.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|d| *d <= Duration::from_millis(300));
        assert!(again, "{:?}", asked.lock().unwrap_or_else(|e| e.into_inner()));
        super::clear_alarms();
        super::clear_alarm();
    }

    #[test]
    fn a_decoder_set_for_pictures_decodes_them() {
        let mut pm = Pixmap::new(3, 2).unwrap_or_else(|| panic!("pixmap"));
        pm.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        let png = pm.encode_png().unwrap_or_else(|e| panic!("{e}"));
        let calls = Arc::new(AtomicUsize::new(0));
        // Stands in for the browser's decoder: the picture as RAW pixels, or the bytes back.
        let counted = calls.clone();
        let raw: ImageDecoder = Box::new(move |b: Vec<u8>, done: Decoded| {
            counted.fetch_add(1, Ordering::Relaxed);
            let p = decode_image(&b).unwrap_or_else(|e| panic!("{e}"));
            let mut out = RAW.to_vec();
            out.extend(p.width().to_le_bytes());
            out.extend(p.height().to_le_bytes());
            out.extend(p.data());
            done(Ok(out));
        });
        let back: ImageDecoder = Box::new(|b: Vec<u8>, done: Decoded| done(Err(b)));
        for decoder in [&raw, &back] {
            let got = Arc::new(Mutex::new(None));
            let slot = got.clone();
            decode_with(Ok(png.clone()), Want::Image, Some(decoder), move |p| *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p));
            let got = got.lock().unwrap_or_else(|e| e.into_inner()).take();
            let Some(Ok(Payload::Image(p))) = got else { panic!("no picture") };
            assert_eq!((p.width(), p.height()), (3, 2));
            assert_eq!(p.pixel(1, 1).map(|c| (c.red(), c.green(), c.blue(), c.alpha())), Some((200, 100, 50, 255)));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        // Not a picture, or not wanted as one: decoded here.
        let json = br#"{"a": 1}"#.to_vec();
        decode_with(Ok(json), Want::Json, Some(&raw), |p| assert!(matches!(p, Ok(Payload::Json(_)))));
        decode_with(Ok(b"junk".to_vec()), Want::Image, Some(&raw), |p| assert!(p.is_err()));
        // Larger than a tile may be, by its header: refused here, never handed to the decoder.
        let big = Pixmap::new(4097, 1).unwrap_or_else(|| panic!("pixmap")).encode_png().unwrap_or_else(|e| panic!("{e}"));
        assert!(!encoded_picture(&big));
        decode_with(Ok(big), Want::Image, Some(&raw), |p| assert!(p.is_err()));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn decodes_pictures_and_documents() {
        let mut pm = Pixmap::new(2, 2).unwrap_or_else(|| panic!("pixmap"));
        pm.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 128));
        let png = pm.encode_png().unwrap_or_default();
        let Payload::Image(back) = decode(&png, Want::Image).unwrap_or(Payload::Empty) else { panic!("not an image") };
        assert_eq!((back.width(), back.height()), (2, 2));
        assert!(matches!(decode(b"{\"a\": 1}", Want::Json), Ok(Payload::Json(_))));
        assert!(matches!(decode(b"", Want::Image), Ok(Payload::Empty)));
        assert!(decode(b"not a picture", Want::Image).is_err_and(|e| e.starts_with(NOT_A_PICTURE)));
        // A picture that can't be read (here, cut short) is no document: said as it is.
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", Want::Image).is_err_and(|e| !e.starts_with(NOT_A_PICTURE)));
        assert!(decode(b"{", Want::Json).is_err());
    }

    /// A server on this computer answering each request with the next of `answers`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn serve(answers: Vec<String>) -> String {
        serve_bytes(answers.into_iter().map(String::into_bytes).collect())
    }

    /// Both responses on one owned keep-alive socket retain its actual local provenance,
    /// including when the URL's hostname alone would classify it as public.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reused_native_connection_keeps_its_origin() {
        use std::io::Write;
        for named in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                for i in 0..2 {
                    assert!(read_request(&mut stream).starts_with("GET /"), "both requests must use the accepted socket");
                    let connection = if i == 0 { "keep-alive" } else { "close" };
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: {connection}\r\n\r\n{{}}").unwrap();
                }
            });
            let agent = native::checked_agent(native::agent().config().clone(), LocalAnswer(address), false);
            let host = if named { format!("reuse.public.example:{}", address.port()) } else { address.to_string() };
            for path in ["first", "second"] {
                let url = format!("http://{host}/{path}");
                let answer = native::fetch_answer(&agent, &url, crate::address::Reach::Local, false, &[]).unwrap();
                assert_eq!(answer.origin.reach, crate::address::Reach::Local);
                assert_eq!(answer.origin.url, url);
                assert_eq!(answer.bytes, b"{}");
            }
            server.join().unwrap();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn serve_bytes(answers: Vec<Vec<u8>>) -> String {
        serve_recorded(answers).0
    }

    /// Reads a whole request from `stream`, body too: answering and closing while a POST's body
    /// is still arriving resets the connection, and the client sees that instead of the answer.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut request = Vec::new();
        let mut buf = [0u8; 2048];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            request.extend_from_slice(&buf[..n]);
            let Some(head_end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if request.len() >= head_end + 4 + length {
                break;
            }
        }
        String::from_utf8_lossy(&request).into_owned()
    }

    /// A slow download counts its bytes as they come, against the total its answer says, and one
    /// no longer wanted (`with_still`: a download's Cancel) stops at the next bytes that come,
    /// rather than reading the rest of its body.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_slow_download_counts_its_progress_and_stops_once_no_longer_wanted() {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering};
        let _turn = crate::cache::turn();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = read_request(&mut stream);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n");
            // A kilobyte every 20 ms: 20 s for the whole body.
            for _ in 0..1000 {
                if stream.write_all(&[0u8; 1000]).is_err() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: simulate a slow download body
            }
        });
        let wanted = std::sync::Arc::new(AtomicBool::new(true));
        let still_wanted = wanted.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let progress = std::sync::Arc::new(super::Progress::default());
        super::with_still(std::sync::Arc::new(move || still_wanted.load(Ordering::Relaxed)), || {
            super::with_progress(Some(progress.clone()), || {
                super::download_limited(&format!("http://{addr}/big.bin"), 2_000_000, Box::new(move |r| tx.send(r).unwrap_or_default()))
            })
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while progress.received() < 5_000 {
            assert!(std::time::Instant::now() < deadline, "nothing counted: {progress:?}");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for download progress
        }
        assert_eq!(progress.total.load(Ordering::Relaxed), 1_000_000);
        let first = progress.received();
        std::thread::sleep(std::time::Duration::from_millis(200)); // test-wait: sample progress again after more body chunks
        let then = progress.received();
        assert!(then > first && then < 1_000_000, "{first} then {then}");
        assert!(progress.fraction().is_some_and(|f| f > 0.0 && f < 1.0), "{progress:?}");
        wanted.store(false, Ordering::Relaxed);
        let r = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the download kept reading its body");
        assert!(r.as_ref().is_err_and(|e| e.contains(super::CANCELLED_READ)), "{r:?}");
    }

    /// A read-queue worker's error for `url`, as the file's reader gets it.
    #[cfg(not(target_arch = "wasm32"))]
    fn worker_error(url: String) -> String {
        let (tx, rx) = std::sync::mpsc::channel();
        super::fetch_bytes(url, Box::new(move |r| tx.send(r).unwrap_or_default()), &[]);
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the worker answered").unwrap_err()
    }

    /// A refused first read of a file (a range from byte 0: a COG's or PMTiles archive's header)
    /// or of a connection's test tile says what the server answered (#3938); a later range keeps
    /// the status alone.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_files_first_read_says_what_the_server_answered() {
        let _turn = crate::cache::turn();
        let said = "Coverage refused: bbox outside the collection";
        let base = serve_bytes(vec![refusal("400 Bad Request", "Content-Type: text/plain\r\n", said.as_bytes())]);
        let e = worker_error(format!("{base}/a.tif{RANGE}0-65535"));
        assert!(e.ends_with(&format!("http status: 400: {said}")), "{e}");
        let base = serve_bytes(vec![refusal("400 Bad Request", "Content-Type: text/plain\r\n", said.as_bytes())]);
        let e = worker_error(format!("{base}/a.tif{RANGE}65536-131071"));
        assert!(e.ends_with("http status: 400"), "{e}");
        let base = serve_bytes(vec![refusal("400 Bad Request", "", b"Key expired")]);
        let e = worker_error(format!("{TILE_SAMPLE}{base}/1/2/3.png"));
        assert!(e.ends_with("http status: 400: Key expired"), "{e}");
        // A map tile keeps its status alone.
        let base = serve_bytes(vec![refusal("400 Bad Request", "", b"Key expired")]);
        let e = worker_error(format!("{base}/1/2/3.png"));
        assert!(e.ends_with("http status: 400"), "{e}");
    }

    /// A first read's refusal that repeats the login it carried keeps the status alone (#3938),
    /// as a blocking download's does.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_first_reads_refusal_repeating_its_login_keeps_the_status() {
        use crate::logins::{self, Method};
        let _turn = crate::cache::turn();
        let key = "first-read-key-55102";
        let base = serve_bytes(vec![refusal("400 Bad Request", "", format!("Invalid key {key}").as_bytes())]);
        let binding = logins::activate(&base, "first-read/echo", Method::Query("api_key".into()), key, true).unwrap();
        let bound = logins::bind(&binding, &format!("{base}/a.tif")).unwrap();
        let e = worker_error(format!("{bound}{RANGE}0-65535"));
        assert!(logins::deactivate(&binding));
        assert!(e.ends_with("http status: 400") && !e.contains(key), "{e}");
    }

    /// A GeoParquet's first read asks for the file's last bytes: refused, it says what the server
    /// answered (#3892), as a header's does; a later range keeps the status alone.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_read_of_a_files_last_bytes_says_what_the_server_answered() {
        let _turn = crate::cache::turn();
        let said = "Coverage refused: bbox outside the collection";
        let refused = refusal("400 Bad Request", "Content-Type: text/plain\r\n", said.as_bytes());
        let (base, asked) = serve_recorded(vec![refused.clone()]);
        let e = worker_error(format!("{DOWNLOAD}{base}/a.parquet{TAIL}262144"));
        assert_eq!(e, format!("http status: 400: {said}"));
        assert!(asked.recv().unwrap().to_ascii_lowercase().contains("range: bytes=-262144"));
        let base = serve_bytes(vec![refused]);
        let e = worker_error(format!("{DOWNLOAD}{base}/a.parquet{RANGE}65536-131071"));
        assert_eq!(e, "http status: 400");
    }

    /// A store that answers the last bytes with 501 is asked for the file's length, then for those
    /// bytes by their place: refused at either, the error is that refusal's, with its answer and not
    /// the 501's (#3892).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_after_a_501_for_the_last_bytes_says_its_own_answer() {
        let _turn = crate::cache::turn();
        let no_suffix = refusal("501 Not Implemented", "", b"No suffix ranges here");
        let length = refusal("206 Partial Content", "Content-Range: bytes 0-0/10\r\n", b"0");
        let quota = refusal("403 Forbidden", "", b"Quota exceeded");
        for (answers, ranges) in [
            (vec![no_suffix.clone(), quota.clone()], vec!["bytes=-4", "bytes=0-0"]),
            (vec![no_suffix, length, quota], vec!["bytes=-4", "bytes=0-0", "bytes=6-9"]),
        ] {
            let (base, asked) = serve_recorded(answers);
            let e = worker_error(format!("{DOWNLOAD}{base}/a.parquet{TAIL}4"));
            assert_eq!(e, "http status: 403: Quota exceeded", "{ranges:?}");
            let asked: Vec<String> = asked
                .iter()
                .filter_map(|r| r.to_ascii_lowercase().lines().find_map(|l| l.strip_prefix("range: ").map(str::to_string)))
                .collect();
            assert_eq!(asked, ranges);
        }
    }

    /// A refused read of a file's last bytes that repeats the key it carried, a login's or the
    /// address's, keeps the status alone (#3892).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_read_of_the_last_bytes_repeating_its_key_keeps_the_status() {
        use crate::logins::{self, Method};
        let _turn = crate::cache::turn();
        let key = "last-bytes-key-38920";
        let echo = refusal("400 Bad Request", "", format!("Invalid key {key}").as_bytes());
        let base = serve_bytes(vec![echo.clone()]);
        let binding = logins::activate(&base, "last-bytes/echo", Method::Query("api_key".into()), key, true).unwrap();
        let bound = logins::bind(&binding, &format!("{base}/a.parquet")).unwrap();
        let e = worker_error(format!("{DOWNLOAD}{bound}{TAIL}262144"));
        assert!(logins::deactivate(&binding));
        assert_eq!(e, "http status: 400");
        let base = serve_bytes(vec![echo]);
        let e = worker_error(format!("{DOWNLOAD}{base}/a.parquet?api_key={key}{TAIL}262144"));
        assert_eq!(e, "http status: 400");
    }

    /// A Cancel while a first read's refusal is being read ends the read (#3938): the error keeps
    /// the status alone, without the part of the answer that came.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancel_ends_a_first_reads_refusal() {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering};
        let _turn = crate::cache::turn();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = read_request(&mut stream);
            let _ = write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Length: 100000\r\nConnection: close\r\n\r\nCoverage refused");
            // A byte every 50 ms: over an hour for the whole answer.
            for _ in 0..100_000 {
                if stream.write_all(b" ").is_err() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: simulate an answer that trickles in
            }
        });
        let wanted = std::sync::Arc::new(AtomicBool::new(true));
        let still_wanted = wanted.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        super::with_still(std::sync::Arc::new(move || still_wanted.load(Ordering::Relaxed)), || {
            super::fetch_bytes(format!("http://{addr}/a.tif{RANGE}0-65535"), Box::new(move |r| tx.send(r).unwrap_or_default()), &[])
        });
        std::thread::sleep(std::time::Duration::from_millis(300)); // test-wait: let the worker start reading the answer
        let asked = std::time::Instant::now();
        wanted.store(false, Ordering::Relaxed);
        let r = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read went on after its Cancel");
        assert!(asked.elapsed() < std::time::Duration::from_secs(10));
        assert!(r.as_ref().is_err_and(|e| !e.contains("Coverage")), "{r:?}");
    }

    /// A refusal whose answer ends before its length (#3938): what came is not shown as all the server
    /// said. Its error keeps the status, and its details keep its kept headers.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_cut_short_keeps_its_headers_not_its_answer() {
        let _turn = crate::cache::turn();
        let cut =
            b"HTTP/1.1 400 Bad Request\r\nX-Request-Id: req-3938\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nCoverage refused"
                .to_vec();
        let base = serve_bytes(vec![cut]);
        let f = native::fetch_answer(&native::agent(), &format!("{base}/a.tif{RANGE}0-65535"), crate::address::Reach::Local, true, &[])
            .expect_err("a refusal");
        assert_eq!(f.text(), "http status: 400");
        assert!(f.excerpt().is_none(), "{:?}", f.excerpt());
        assert_eq!(f.header("x-request-id"), Some("req-3938"));
    }

    /// A refusal cut short that repeats the request's login is dropped whole, as one read whole is
    /// (#3938): what came is checked before the excerpt is left out, and no header is kept.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_cut_short_repeating_its_login_keeps_only_the_status() {
        use crate::logins::{self, Method};
        let _turn = crate::cache::turn();
        let key = "cut-short-key-80417";
        let cut = format!(
            "HTTP/1.1 400 Bad Request\r\nX-Request-Id: req-3938\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nInvalid key {key}"
        );
        let base = serve_bytes(vec![cut.into_bytes()]);
        let binding = logins::activate(&base, "cut-short/echo", Method::Query("api_key".into()), key, true).unwrap();
        let bound = logins::bind(&binding, &format!("{base}/a.tif")).unwrap();
        let got = native::fetch_answer(&native::agent(), &format!("{bound}{RANGE}0-65535"), crate::address::Reach::Local, true, &[]);
        assert!(logins::deactivate(&binding));
        let f = got.expect_err("a refusal");
        assert_eq!(f.text(), "http status: 400");
        assert!(f.excerpt().is_none() && f.header("x-request-id").is_none(), "{f:?}");
    }

    /// A login-carrying redirect refused for where it leads drops the destination and stays a
    /// policy refusal, so a header probe doesn't fall back to its cached snapshot (#3825).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_sanitized_redirect_refusal_is_still_a_refusal() {
        let destination = "http://192.168.1.9/data.tif?token=secret";
        let refused = crate::address::Origin { url: "https://public.example/a.tif".into(), reach: crate::address::Reach::Public }
            .check(destination)
            .unwrap_err();
        assert!(crate::address::is_refusal(&refused), "{refused}");
        let said = native::redirect_refused(&refused);
        assert!(crate::address::is_refusal(&said), "{said}");
        assert!(!said.contains("192.168") && !said.contains("secret"), "{said}");
        // Another reason the destination isn't followed stays a plain failure.
        let other = native::redirect_refused("a document cannot select another service login");
        assert_eq!(other, "redirect destination is not allowed");
        assert!(!crate::address::is_refusal(&other));
    }

    /// What tells errors apart reads them without a refusing server's words (#3938).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn own_words_leave_out_the_answer() {
        assert_eq!(own_words("https://x.org/a: http status: 400: larger than 3 bytes"), "https://x.org/a: http status: 400");
        for kept in ["http status: 400", "http status: 503 (retry after 3 s)", "larger than 3 bytes", "http status: 5x0: a"] {
            assert_eq!(own_words(kept), kept);
        }
        // A server's words that read like the fallback to a download aren't taken for it.
        let read_whole = rustgis_data::source::remote::READ_WHOLE;
        assert!(!own_words(&format!("https://x.org/a.fgb: http status: 400: this file {read_whole}")).contains(read_whole));
        assert!(first_read(&format!("https://x.org/a.tif{RANGE}0-16383")));
        assert!(first_read(&format!("{DOWNLOAD}https://x.org/a.fgb{RANGE}0-7")));
        assert!(first_read(&format!("{DOWNLOAD}https://x.org/a.parquet{TAIL}262144")));
        assert!(first_read(&format!("{TILE_SAMPLE}https://x.org/1/2/3.png")));
        assert!(!first_read(&format!("https://x.org/a.tif{RANGE}16384-32767")));
        assert!(!first_read(&format!("{DOWNLOAD}https://x.org/a.parquet{RANGE}16384-32767")));
        assert!(!first_read("https://x.org/1/2/3.png"));
        // A whole file isn't a part of one, nor is a mark that asks for no bytes.
        assert!(!first_read(&format!("{DOWNLOAD}https://x.org/a.parquet")));
        assert!(!first_read(&format!("{DOWNLOAD}https://x.org/a.parquet{TAIL}0")));
    }

    /// A later part of a download (a Shapefile's) whose answer doesn't say its size leaves the
    /// total unknown, so the bar shows megabytes, not 100 % while its bytes still come.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_part_of_unknown_size_leaves_the_total_unknown() {
        use std::io::Write;
        let _turn = crate::cache::turn();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Sent once the test has looked at the progress mid-download. The server holds the
        // response open until then, so the progress is read while bytes are still to come, and
        // then sends the rest at once: no sleeps for a busy runner to stretch (macOS CI). A
        // failed assertion drops the sender, and the server closes the response at once rather
        // than holding a download in flight for the tests after this one.
        let (release, released) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let _ = stream.set_nodelay(true);
                let path = read_request(&mut stream).split_whitespace().nth(1).unwrap_or("").to_string();
                if path == "/a.shp" {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789");
                    continue;
                }
                // Chunked, so no length: 10 kB, past the 5 kB the test waits for, then a pause
                // until the test has looked.
                let chunk = format!("3e8\r\n{}\r\n", "x".repeat(1000));
                let head = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{}", chunk.repeat(10));
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                if released.recv_timeout(std::time::Duration::from_secs(30)).is_err() {
                    return;
                }
                if stream.write_all(chunk.repeat(190).as_bytes()).is_err() {
                    return;
                }
                let _ = write!(stream, "0\r\n\r\n");
            }
        });
        let progress = std::sync::Arc::new(super::Progress::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let first = tx.clone();
        super::with_progress(Some(progress.clone()), || {
            super::download_limited(&format!("http://{addr}/a.shp"), 1_000_000, Box::new(move |r| first.send(r).unwrap_or_default()))
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(progress.fraction(), Some(1.0));
        super::with_progress(Some(progress.clone()), || {
            super::download_limited(&format!("http://{addr}/a.dbf"), 1_000_000, Box::new(move |r| tx.send(r).unwrap_or_default()))
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while progress.received() < 5_000 {
            assert!(std::time::Instant::now() < deadline, "nothing counted: {progress:?}");
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for download progress
        }
        assert_eq!(progress.fraction(), None, "{progress:?}");
        let _ = release.send(());
        assert!(rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap().is_ok());
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn serve_recorded(answers: Vec<Vec<u8>>) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for answer in answers {
                let Ok((mut stream, _)) = listener.accept() else { return };
                let _ = sent.send(read_request(&mut stream));
                let _ = stream.write_all(&answer);
            }
        });
        (format!("http://{addr}"), received)
    }

    /// Serves every connection to the returned address with what `answer` gives for its request
    /// path, sending each request to the receiver. It answers until the test binary exits, so its
    /// thread and listener live that long.
    #[cfg(not(target_arch = "wasm32"))]
    fn serve_by_path(answer: impl Fn(&str) -> Vec<u8> + Send + 'static) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let request = read_request(&mut stream);
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                let _ = sent.send(request);
                let _ = stream.write_all(&answer(&path));
            }
        });
        (format!("http://{addr}"), received)
    }

    #[test]
    fn get_preparation_keeps_explicit_service_authority_over_ambient_s3() {
        let _turn = crate::cache::turn();
        use crate::{
            logins::{self, Method},
            s3,
        };
        let base = "https://get-preparation-login.example";
        let name = "get-preparation-ambient-s3";
        s3::connect(s3::Connection {
            name: name.into(),
            endpoint: Some(base.into()),
            region: s3::DEFAULT_REGION.into(),
            buckets: Vec::new(),
            credentials: Some(s3::Credentials {
                access_key_id: "PREPARATIONKEY".into(),
                secret_access_key: "preparation-s3-secret".into(),
                session_token: Some("preparation-s3-token".into()),
            }),
        })
        .unwrap();
        let plain = format!("{base}/service%2Fpath?query=a%20b");
        assert!(prepare_get(&plain).unwrap().signed);
        let binding =
            logins::activate(base, "get-preparation/service", Method::Header("Authorization".into()), "Bearer service-secret", false)
                .unwrap();
        let bound = logins::bind(&binding, &plain).unwrap();
        // This is the shared preparation used before browser RequestInit construction:
        // no S3 canonicalization or signing headers survive the explicit binding.
        let prepared = prepare_get(&bound).unwrap();
        assert_eq!(prepared.url, plain);
        assert!(!prepared.signed);
        assert!(prepared.headers.is_empty());
        let target = logins::inherit(&bound, &prepared.url);
        let login = logins::apply(&target).unwrap().unwrap();
        assert_eq!(login.url, plain);
        assert_eq!(login.header, Some(("Authorization".into(), "Bearer service-secret".into())));
        // Preparation itself carries no credential or authority: after revocation both
        // fresh preparation and send-time application fail instead of using ambient S3.
        assert!(logins::deactivate(&binding));
        assert!(prepare_get(&bound).unwrap_err().contains("no longer active"));
        assert!(logins::apply(&target).is_err());
        assert!(prepare_get(&plain).unwrap().signed);
        assert!(s3::disconnect(name));
    }

    /// A Copernicus Data Space token, from a fake Keycloak, read by fake data hosts on this
    /// computer: refused without it, a range read with it, and never past a redirect elsewhere.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_copernicus_token_goes_to_its_data_hosts_only_and_never_past_a_redirect() {
        let _turn = crate::cache::turn();
        use crate::copernicus;
        copernicus::logout();
        let grant = r#"{"access_token":"synthetic-cdse-access","expires_in":1800,"refresh_expires_in":3600,"refresh_token":"synthetic-cdse-refresh"}"#;
        let keycloak = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{grant}",
            grant.len()
        );
        let (identity, _) = serve_recorded(vec![keycloak.into_bytes()]);
        let (elsewhere, elsewhere_asked) =
            serve_recorded(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nelse".to_vec()]);
        let refused = br#"{"code":"DAT-ZIP-604","message":"Token not found"}"#;
        let mut unauthorized = format!(
            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            refused.len()
        )
        .into_bytes();
        unauthorized.extend_from_slice(refused);
        let partial =
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/100\r\nContent-Length: 4\r\nConnection: close\r\n\r\nII*\0".to_vec();
        let away =
            format!("HTTP/1.1 302 Found\r\nLocation: {elsewhere}/copy.tif\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes();
        // A refusal that echoes the token back, in a header and in its body.
        let echoed = "echo synthetic-cdse-access";
        let forbidden = format!(
            "HTTP/1.1 403 Forbidden
x-request-id: synthetic-cdse-access
Content-Length: {}
Connection: close

{echoed}",
            echoed.len()
        )
        .into_bytes();
        let (data, data_asked) = serve_recorded(vec![unauthorized, partial, away, forbidden]);
        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).push(data.clone());
        let agent = native::agent();
        let file = format!("{data}/odata/v1/Products(abc)/Nodes(p)/Nodes(f.tif)/$value");

        // Without a sign-in: the 401 says what to do.
        let e = native::get(&agent, &format!("{file}{RANGE}0-3"), &[]).unwrap_err();
        assert!(e.contains("f.tif: Copernicus Data Space asks for a sign-in") && e.contains("copernicus.login"), "{e}");
        let asked = data_asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(!asked.contains("authorization:"), "{asked}");

        // Signed in: the range is read with the token.
        copernicus::login_at(&identity, "synthetic.user@example.invalid", "synthetic-password", None).unwrap();
        assert_eq!(native::get(&agent, &format!("{file}{RANGE}0-3"), &[]).unwrap(), b"II*\0");
        let asked = data_asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(asked.contains("authorization: bearer synthetic-cdse-access\r\n"), "{asked}");
        assert!(asked.contains("range: bytes=0-3\r\n"), "{asked}");

        // A redirect off the data hosts goes without it.
        assert_eq!(native::get(&agent, &format!("{data}/away"), &[]).unwrap(), b"else");
        let asked = data_asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(asked.contains("authorization: bearer synthetic-cdse-access\r\n"), "{asked}");
        let followed = elsewhere_asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(followed.starts_with("get /copy.tif http/1.1\r\n"), "{followed}");
        assert!(!followed.contains("authorization") && !followed.contains("synthetic-cdse"), "{followed}");

        // A detailed download's refusal keeps no header or body from a hop that carried the token.
        let failure = native::get_detailed(&agent, &format!("{data}/echo")).unwrap_err();
        assert!(failure.answer.is_none(), "{failure:?}");
        assert!(!format!("{failure:?}").contains("synthetic-cdse"), "{failure:?}");

        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| *h != data);
        copernicus::logout();
    }

    /// An anonymous request (a plugin's `host.fetch`) carries no sign-in's token: Copernicus Data
    /// Space's and an ArcGIS portal's apply to the same address read plainly, and none to it read
    /// anonymously. (Earthdata's token is global state another test owns, and goes through the
    /// same gate.)
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_anonymous_request_carries_no_sign_in() {
        let _turn = crate::cache::turn();
        use crate::{arcgis_auth, copernicus};
        let grant = r#"{"access_token":"synthetic-cdse-access","expires_in":1800,"refresh_expires_in":3600,"refresh_token":"synthetic-cdse-refresh"}"#;
        let keycloak = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{grant}",
            grant.len()
        );
        let (identity, _) = serve_recorded(vec![keycloak.into_bytes()]);
        let (cdse, _) = serve_recorded(Vec::new());
        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).push(cdse.clone());
        copernicus::login_at(&identity, "synthetic.user@example.invalid", "synthetic-password", None).unwrap();
        let portal = "https://anonymous-sign-in.example/portal";
        let soon = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() as i64 + 3600;
        let grant =
            arcgis_auth::Grant { access_token: "portal-token".into(), refresh_token: None, expires_at: soon, username: "ana".into() };
        arcgis_auth::sign_in(portal, "client", grant, arcgis_auth::scopes_for(portal, None, &[]));
        for (url, header) in [
            (format!("{cdse}/odata/v1/Products(abc)/$value"), "Authorization"),
            ("https://anonymous-sign-in.example/portal/sharing/rest/content/items/a/data".to_string(), "X-Esri-Authorization"),
        ] {
            let plain = native::sign_ins(false, None, &url);
            assert!(plain.iter().any(|(name, _, _)| *name == header), "{url}: {plain:?}");
            let prepared = crate::s3::prepare(&crate::s3::anonymous(&url)).unwrap();
            assert!(prepared.anonymous && !prepared.signed, "{url}");
            assert_eq!(prepared.url, url);
            assert!(prepared.bare() && native::sign_ins(prepared.bare(), None, &url).is_empty(), "{url}");
            assert!(!crate::s3::prepare(&url).unwrap().anonymous, "{url}");
        }
        arcgis_auth::sign_out(Some(portal));
        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| *h != cdse);
        copernicus::logout();
    }

    /// A native GET of an anonymous address sends no sign-in's token, there or where a redirect
    /// leads, while the same address read plainly carries it: a Copernicus Data Space sign-in and
    /// fake data hosts on this computer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_anonymous_get_sends_no_token_at_any_hop() {
        let _turn = crate::cache::turn();
        use crate::copernicus;
        let grant = r#"{"access_token":"synthetic-cdse-access","expires_in":1800,"refresh_expires_in":3600,"refresh_token":"synthetic-cdse-refresh"}"#;
        let keycloak = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{grant}",
            grant.len()
        );
        let (identity, _) = serve_recorded(vec![keycloak.into_bytes()]);
        let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata".to_vec();
        let refused = b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (data, data_asked) = serve_recorded(vec![ok.clone(), ok.clone(), ok, refused]);
        let to_data = format!("HTTP/1.1 302 Found\r\nLocation: {data}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes();
        let (start, start_asked) = serve_recorded(vec![to_data]);
        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).push(data.clone());
        copernicus::login_at(&identity, "synthetic.user@example.invalid", "synthetic-password", None).unwrap();
        let agent = native::agent();
        let timeout = Duration::from_secs(5);

        // Read plainly, the data host gets the token.
        assert_eq!(native::get(&agent, &format!("{data}/plain"), &[]).unwrap(), b"data");
        let asked = data_asked.recv_timeout(timeout).unwrap().to_ascii_lowercase();
        assert!(asked.contains("authorization: bearer synthetic-cdse-access\r\n"), "{asked}");

        // Read anonymously, it doesn't, nor where a redirect leads.
        assert_eq!(native::get(&agent, &crate::s3::anonymous(&format!("{data}/direct")), &[]).unwrap(), b"data");
        let asked = data_asked.recv_timeout(timeout).unwrap().to_ascii_lowercase();
        assert!(asked.starts_with("get /direct http/1.1\r\n"), "{asked}");
        assert!(!asked.contains("authorization") && !asked.contains("synthetic-cdse"), "{asked}");
        assert_eq!(native::get(&agent, &crate::s3::anonymous(&format!("{start}/start")), &[]).unwrap(), b"data");
        let first = start_asked.recv_timeout(timeout).unwrap().to_ascii_lowercase();
        let hop = data_asked.recv_timeout(timeout).unwrap().to_ascii_lowercase();
        assert!(hop.starts_with("get /hop http/1.1\r\n"), "{hop}");
        for text in [&first, &hop] {
            assert!(!text.contains("authorization") && !text.contains("synthetic-cdse"), "{text}");
        }

        // Refused, it says so plainly: no token went, so signing in again wouldn't help.
        let e = native::get(&agent, &crate::s3::anonymous(&format!("{data}/refused")), &[]).unwrap_err();
        assert!(!e.contains("Copernicus Data Space") && !e.contains("copernicus.login"), "{e}");
        assert!(e.contains("401"), "{e}");

        copernicus::TEST_HOSTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|h| *h != data);
        copernicus::logout();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn explicit_service_login_beats_ambient_s3_on_native_get_and_redirect() {
        let _turn = crate::cache::turn();
        use crate::{
            logins::{self, Method},
            s3,
        };
        let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_vec();
        let redirect = b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, asked) = serve_recorded(vec![ok.clone(), redirect.clone(), ok.clone(), redirect, ok]);
        let name = "native-get-ambient-s3";
        s3::connect(s3::Connection {
            name: name.into(),
            endpoint: Some(base.clone()),
            region: s3::DEFAULT_REGION.into(),
            buckets: Vec::new(),
            credentials: Some(s3::Credentials {
                access_key_id: "NATIVEGETKEY".into(),
                secret_access_key: "native-get-s3-secret".into(),
                session_token: Some("native-get-s3-token".into()),
            }),
        })
        .unwrap();
        let agent = native::agent();
        let plain = format!("{base}/start");
        assert_eq!(native::get(&agent, &plain, &[]).unwrap(), b"tile");
        let received = asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(received.contains("authorization: aws4-hmac-sha256 credential=nativegetkey/"));
        assert!(received.contains("x-amz-security-token: native-get-s3-token\r\n"));
        for (header, value) in
            [("Authorization", logins::basic("service-user", "service-password")), ("X-Service-Key", "explicit-service-key".to_string())]
        {
            let binding = logins::activate(&base, "native-get/service", Method::Header(header.into()), &value, true).unwrap();
            let bound = logins::bind(&binding, &plain).unwrap();
            assert_eq!(native::get(&agent, &bound, &[]).unwrap(), b"tile");
            for path in ["/start", "/next"] {
                let received = asked.recv_timeout(Duration::from_secs(5)).unwrap().to_ascii_lowercase();
                assert!(received.starts_with(&format!("get {path} http/1.1\r\n")), "{received}");
                assert!(received.contains(&format!("{}: {}\r\n", header.to_ascii_lowercase(), value.to_ascii_lowercase())), "{received}");
                assert!(!received.contains("aws4-hmac-sha256") && !received.contains("x-amz-"), "{received}");
                assert!(!received.contains("nativegetkey") && !received.contains("native-get-s3-token"), "{received}");
            }
            assert!(logins::deactivate(&binding));
            let failure = native::get(&agent, &bound, &[]).unwrap_err();
            assert!(failure.contains("no longer active"), "{failure}");
        }
        assert!(s3::disconnect(name));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logins_headers_follow_same_origin_redirects() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (base, asked) = serve_recorded(
            [
                "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile",
            ]
            .into_iter()
            .map(|s| s.as_bytes().to_vec())
            .collect(),
        );
        let binding = logins::activate(&base, "same-origin", Method::Header("X-Service-Key".into()), "same-origin-secret", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/start")).unwrap();
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap(), b"tile");
        for request in asked.iter().take(2) {
            assert!(request.to_ascii_lowercase().contains("x-service-key: same-origin-secret\r\n"));
        }
        assert!(logins::deactivate(&binding));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logins_redirects_never_pick_up_another_origins_login() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (other, asked) = serve_recorded(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_vec()]);
        let base = serve(vec![format!("HTTP/1.1 302 Found\r\nLocation: {other}/tile\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")]);
        let first = logins::activate(&base, "first", Method::Header("X-Service-Key".into()), "first-secret", true).unwrap();
        let second = logins::activate(&other, "second", Method::Header("X-Service-Key".into()), "second-secret", true).unwrap();
        let url = logins::bind(&first, &format!("{base}/start")).unwrap();
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap(), b"tile");
        let request = asked.recv_timeout(std::time::Duration::from_secs(5)).unwrap().to_ascii_lowercase();
        assert!(!request.contains("x-service-key"));
        assert!(!request.contains("first-secret") && !request.contains("second-secret"));
        assert!(logins::deactivate(&first));
        assert!(logins::deactivate(&second));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_says_whether_a_redirect_led_to_another_origin() {
        let _turn = crate::cache::turn();
        const REFUSED: &str = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let redirect = |to: &str| format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let other = serve(vec![REFUSED.into()]);
        for (to, elsewhere) in [("/next".to_string(), false), (format!("{other}/next"), true)] {
            let base = serve(vec![redirect(&to), REFUSED.into()]);
            let failure = native::get_detailed_omitting(&native::agent(), &format!("{base}/start"), &[]).unwrap_err();
            assert_eq!((failure.status(), failure.elsewhere), (Some(401), elsewhere), "{to}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_connection_test_document_has_a_one_minute_default() {
        let url = "https://example.org/api";
        let linked = (1024, Duration::from_secs(10));
        for (limits, (bytes, wait)) in [(None, (MAX_DOWNLOAD, Duration::from_secs(60))), (Some(linked), linked)] {
            let (marked, timeout) = test_document_request(url, limits);
            assert_eq!(split_download_limit(&marked), (url, Some(bytes)));
            assert_eq!(native::download_agent(timeout).config().timeouts().global, Some(wait));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_document_test_with_a_login_keeps_only_the_status_after_a_redirect() {
        use crate::logins::{self, Method};
        let _turn = crate::cache::turn();
        let refused = refusal("403 Forbidden", "X-Request-Id: example\r\n", b"no access");
        let other = serve_bytes(vec![refused.clone(), refused]);
        let redirect = format!("HTTP/1.1 302 Found\r\nLocation: {other}/list\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let base = serve(vec![redirect.clone(), redirect]);
        let url = format!("{base}/collections");
        let binding = logins::activate(&base, "document-test", Method::Header("X-Key".into()), "RGSYNTH_login", true).unwrap();
        for (asked, detailed) in [(logins::bind(&binding, &url).unwrap(), false), (url, true)] {
            let marked = format!("{DOCUMENT_TEST}1024:{asked}");
            let failure = native::get_detailed(&native::agent(), &marked).unwrap_err();
            assert_eq!((failure.status(), failure.elsewhere), (Some(403), true));
            assert_eq!(failure.answer.is_some(), detailed);
        }
        assert!(logins::deactivate(&binding));
    }

    /// An API key in the query goes to the login's origin on every hop there, replacing a stale
    /// copy of the parameter (once, in any case or escaping), and never to a redirect's other origin.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn query_logins_reach_their_origin_only_and_never_a_redirect_target() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (other, other_asked) = serve_recorded(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_vec()]);
        let (base, asked) = serve_recorded(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /next?%41PI_key=stale-two&y=2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            format!("HTTP/1.1 302 Found\r\nLocation: {other}/tile?api_key=foreign\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes(),
        ]);
        let secret = "query-secret/+é";
        let encoded = "query-secret%2F%2B%C3%A9";
        let first = logins::activate(&base, "query-first", Method::Query("api_key".into()), secret, true).unwrap();
        let second = logins::activate(&other, "query-second", Method::Query("api_key".into()), "second-secret", true).unwrap();
        let url = logins::bind(&first, &format!("{base}/start?x=1&Api_Key=stale-one")).unwrap();
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap(), b"tile");
        let timeout = std::time::Duration::from_secs(5);
        let one = asked.recv_timeout(timeout).unwrap();
        let two = asked.recv_timeout(timeout).unwrap();
        assert!(one.starts_with(&format!("GET /start?x=1&api_key={encoded} HTTP/1.1\r\n")), "{one}");
        assert!(two.starts_with(&format!("GET /next?y=2&api_key={encoded} HTTP/1.1\r\n")), "{two}");
        let foreign = other_asked.recv_timeout(timeout).unwrap();
        assert!(foreign.starts_with("GET /tile?api_key=foreign HTTP/1.1\r\n"), "{foreign}");
        for text in [&one, &two, &foreign] {
            assert!(!text.contains("stale") && !text.contains("second-secret"), "{text}");
        }
        assert!(!foreign.contains(encoded) && !foreign.contains(secret));
        assert!(logins::deactivate(&first));
        assert!(logins::deactivate(&second));
    }

    /// A connection's ArcGIS token goes in the address as its one `token`, on every hop at its
    /// own origin (replacing a stale copy, any case or escaping), never to a redirect's other
    /// origin, and with no portal sign-in header beside it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arcgis_token_goes_once_to_its_origin_and_never_a_redirect_target() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (other, other_asked) = serve_recorded(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_vec()]);
        let (base, asked) = serve_recorded(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /next?%54oken=stale-two&y=2\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            format!("HTTP/1.1 302 Found\r\nLocation: {other}/tile?token=foreign\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_bytes(),
        ]);
        let token = "connection-token/+=";
        let encoded = "connection-token%2F%2B%3D";
        let first = logins::activate(&base, "arcgis-first", Method::Arcgis { expires_at: None }, token, true).unwrap();
        let second = logins::activate(&other, "arcgis-second", Method::Arcgis { expires_at: None }, "second-token", true).unwrap();
        let url = logins::bind(&first, &format!("{base}/start?x=1&ToKeN=stale-one")).unwrap();
        assert_eq!(native::get(&native::agent(), &url, &[]).unwrap(), b"tile");
        let timeout = std::time::Duration::from_secs(5);
        let one = asked.recv_timeout(timeout).unwrap();
        let two = asked.recv_timeout(timeout).unwrap();
        assert!(one.starts_with(&format!("GET /start?x=1&token={encoded} HTTP/1.1\r\n")), "{one}");
        assert!(two.starts_with(&format!("GET /next?y=2&token={encoded} HTTP/1.1\r\n")), "{two}");
        let foreign = other_asked.recv_timeout(timeout).unwrap();
        assert!(foreign.starts_with("GET /tile?token=foreign HTTP/1.1\r\n"), "{foreign}");
        for text in [&one, &two, &foreign] {
            assert!(!text.contains("stale") && !text.contains("second-token"), "{text}");
            assert!(!text.to_ascii_lowercase().contains("x-esri-authorization"), "{text}");
        }
        assert!(!foreign.contains(encoded) && !foreign.contains(token));
        assert!(logins::deactivate(&first));
        assert!(logins::deactivate(&second));
    }

    /// With a portal sign-in covering the address and the connection's own token applied, only the
    /// connection's is used: the sign-in's is neither sent nor renewed. Another kind of login, or
    /// none, still gets the sign-in's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arcgis_token_outranks_the_portal_sign_in() {
        let _turn = crate::cache::turn();
        use crate::{
            arcgis_auth::{self, Grant},
            logins::{self, Method},
        };
        let portal = "https://explicit-over-portal.example/portal";
        let origin = "https://explicit-over-portal.example";
        let url = "https://explicit-over-portal.example/server/rest/services/A/MapServer";
        let soon = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() as i64 + 3600;
        let grant = Grant { access_token: "portal-token".into(), refresh_token: None, expires_at: soon, username: "ana".into() };
        arcgis_auth::sign_in(portal, "client", grant, arcgis_auth::scopes_for(portal, None, &[]));
        let token = logins::activate(origin, "outranks-token", Method::Arcgis { expires_at: None }, "connection-token", false).unwrap();
        let key = logins::activate(origin, "outranks-key", Method::Header("X-Key".into()), "connection-key", false).unwrap();
        let explicit = logins::apply(&logins::bind(&token, url).unwrap()).unwrap().unwrap();
        let keyed = logins::apply(&logins::bind(&key, url).unwrap()).unwrap().unwrap();
        assert_eq!(explicit.url, format!("{url}?token=connection-token"));
        assert_eq!(native::implicit_arcgis(false, None, url).as_deref(), Some("Bearer portal-token"));
        assert_eq!(native::implicit_arcgis(false, Some(&keyed), url).as_deref(), Some("Bearer portal-token"));
        assert_eq!(native::implicit_arcgis(false, Some(&explicit), url), None);
        assert_eq!(native::implicit_arcgis(true, None, url), None);
        assert!(logins::deactivate(&token));
        assert!(logins::deactivate(&key));
        arcgis_auth::sign_out(Some(portal));
    }

    /// Expiry during request preparation prevents the send, not just accepting its answer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arcgis_token_expiry_during_preparation_blocks_native_sends() {
        if isolate_cache_fixture("cache::tests::arcgis_token_expiry_during_preparation_blocks_native_sends") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::{
            arcgis_token,
            logins::{self, Method},
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        let agent = native::download_agent(std::time::Duration::from_secs(1));
        for (method, final_check) in [("GET", 2), ("HEAD", 1), ("POST", 1)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let now = arcgis_token::now_millis().unwrap();
            let expires = now + 60_000;
            let binding =
                logins::activate(&base, method, Method::Arcgis { expires_at: Some(expires) }, "preparation-expiry-token", true).unwrap();
            let clock = logins::clock_for_test(&binding, now).unwrap();
            let url = logins::bind(&binding, &format!("{base}/prepared")).unwrap();
            let checks = Arc::new(AtomicUsize::new(0));
            let observed = checks.clone();
            let result = with_still(
                Arc::new(move || {
                    // GET also checks its continuation before preparing or applying the login.
                    if observed.fetch_add(1, Ordering::SeqCst) + 1 == final_check {
                        clock.store(expires, Ordering::SeqCst);
                    }
                    true
                }),
                || match method {
                    "GET" => native::get(&agent, &url, &[]).map(|_| ()),
                    "HEAD" => native::head_with(&agent, &url).map(|_| ()),
                    _ => native::post_with(&agent, &url, "{}").map(|_| ()),
                },
            );
            assert_eq!(result.unwrap_err(), arcgis_token::EXPIRED, "{method}");
            assert_eq!(checks.load(Ordering::SeqCst), final_check, "{method}");
            assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "{method}");
            assert!(logins::deactivate(&binding));
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arcgis_token_expiry_blocks_cached_and_in_flight_bytes() {
        if isolate_cache_fixture("cache::tests::arcgis_token_expiry_blocks_cached_and_in_flight_bytes") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::{
            arcgis_token,
            logins::{self, Method},
        };
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let now = arcgis_token::now_millis().unwrap();
        let expires = now + 60_000;
        let binding =
            logins::activate(&base, "expiry-cache-session", Method::Arcgis { expires_at: Some(expires) }, "expiry-cache-token", true)
                .unwrap();
        let clock = logins::clock_for_test(&binding, now).unwrap();
        let cached = logins::bind(&binding, &format!("{base}/cached")).unwrap();
        store(&cached, Entry::Ready(Arc::new(Payload::Json(serde_json::json!({"private": true}))), 64, None));
        assert!(peek(&cached).is_some());
        let pending = logins::bind(&binding, &format!("{base}/pending")).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /pending?token=expiry-cache-token HTTP/1.1"));
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nold-body").unwrap();
            listener
        });
        let worker = std::thread::spawn(move || native::get(&native::agent(), &pending, &[]));
        started_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        clock.store(expires, std::sync::atomic::Ordering::SeqCst);
        release_tx.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap_err(), arcgis_token::EXPIRED);
        let listener = server.join().unwrap();
        assert!(peek(&cached).is_none());
        assert!(matches!(get(&cached, Want::Json), State::Failed(_)));
        assert_eq!(native::get(&native::agent(), &cached, &[]).unwrap_err(), arcgis_token::EXPIRED);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        assert!(logins::deactivate(&binding));
    }

    /// A HEAD and a POST carry the query key too, to the address the caller named.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn query_logins_go_with_head_and_post_requests() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (base, asked) = serve_recorded(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec(),
        ]);
        let binding = logins::activate(&base, "query-head-post", Method::Query("key-name".into()), "a b&c", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data?q=1#frag")).unwrap();
        let agent = native::agent();
        native::head_with(&agent, &url).unwrap();
        assert_eq!(native::post_with(&agent, &url, "{}").unwrap(), b"{}");
        for (method, request) in ["HEAD", "POST"].into_iter().zip(asked.iter().take(2)) {
            assert!(request.starts_with(&format!("{method} /data?q=1&key-name=a%20b%26c HTTP/1.1\r\n")), "{request}");
        }
        assert!(logins::deactivate(&binding));
    }

    /// A refused request that carried a query key is recorded by its plain address: neither the
    /// key (raw or encoded), nor the binding, nor the key's parameter reaches the history, a
    /// failure message or its report.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn query_logins_diagnostics_never_record_the_key() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Filter, History};
        let refused = b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, asked) = serve_recorded(vec![refused; 3]);
        let secret = "query diagnostics/secret";
        let encoded = "query%20diagnostics%2Fsecret";
        let binding = logins::activate(&base, "query-diagnostics", Method::Query("diagnostic_login".into()), secret, true).unwrap();
        let history = History::default();
        let _scope = history.enter();
        let plain = format!("{base}/data.parquet");
        let url = logins::bind(&binding, &plain).unwrap();
        let agent = native::agent();
        let failures = [
            native::get(&agent, &url, &[]).unwrap_err(),
            native::head_with(&agent, &url).unwrap_err(),
            native::post_with(&agent, &url, "{}").unwrap_err(),
        ];
        for request in asked.iter().take(3) {
            assert!(request.contains(&format!("diagnostic_login={encoded}")), "{request}");
        }
        let records = history.records();
        assert_eq!(records.len(), 3, "{records:?}");
        assert_eq!(network_records(&history, &plain).len(), 3, "every record names the plain address: {records:?}");
        let everything = format!("{failures:?}\n{records:?}\n{}", history.report(Filter::All));
        for private in [secret, encoded, binding.as_str(), "diagnostic_login", rustgis_data::login_address::PREFIX] {
            assert!(!everything.contains(private), "{private} reached the diagnostics: {everything}");
        }
        assert!(everything.contains(&plain));
        assert!(logins::deactivate(&binding));
    }

    /// A failed request that carried a login is recorded by its plain address and scrubbed text:
    /// neither the binding that names the login nor its secret reaches the history or its report.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logins_diagnostics_never_record_the_binding_or_the_secret() {
        let _turn = crate::cache::turn();
        use crate::failure::Reason;
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Filter, History};
        let refused = b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, asked) = serve_recorded(vec![refused; 5]);
        let marker = concat!("diagnostics-", "fixture-value");
        let binding = logins::activate(&base, "diagnostics", Method::Header("X-Service-Key".into()), marker, true).unwrap();
        let history = History::default();
        let _scope = history.enter();
        let plain = format!("{base}/data.parquet");
        let url = logins::bind(&binding, &plain).unwrap();
        let prefix = rustgis_data::login_address::PREFIX;
        assert!(url.contains(&binding) && url.contains(prefix));
        let agent = native::agent();
        // A whole read, a range read, an expected status (omitted: said once per server), a HEAD
        // and a POST: every request goes with the login, and each failure is recorded.
        native::get(&agent, &url, &[]).unwrap_err();
        native::get(&agent, &format!("{url}{RANGE}0-9"), &[]).unwrap_err();
        native::get(&agent, &url, &[503]).unwrap_err();
        native::head_with(&agent, &url).unwrap_err();
        native::post_with(&agent, &url, "{}").unwrap_err();
        for request in asked.iter().take(5) {
            assert!(request.to_ascii_lowercase().contains(&format!("x-service-key: {marker}\r\n")), "{request}");
        }
        // A server that echoes the credential, and a transport error that names the address.
        let diagnostics = RequestDiagnostics::new(&url, "GET");
        diagnostics.failed(&Failure::without_answer("", format!("the server repeated {marker}"), Reason::Other));
        let echoed = vec![("www-authenticate".to_string(), format!("Bearer realm={marker}"))];
        diagnostics.failed(&Failure::answered("", 401, &echoed, &[]));
        diagnostics.failed(&Failure::new(&url, format!("{url}: connection reset")));
        let records = history.records();
        // Five requests (the omitted status as a single absence note) and three synthetic failures.
        assert_eq!(records.len(), 8, "{records:?}");
        assert_eq!(network_records(&history, &plain).len(), 8, "every record names the plain address: {records:?}");
        let everything = format!("{records:?}\n{}", history.report(Filter::All));
        for private in [binding.as_str(), marker, prefix] {
            assert!(!everything.contains(private), "{private} reached the diagnostics: {everything}");
        }
        assert!(everything.contains(&plain));
        assert!(logins::deactivate(&binding));
    }

    /// Once any hop carried a login, a later anonymous hop must not regain response details.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn delayed_head_refusal_after_cross_origin_redirect_is_status_only() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Capture, Filter, History};
        use std::io::{Read, Write};
        use std::sync::mpsc::channel;
        use std::time::Duration;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = format!("http://{}", listener.local_addr().unwrap());
        let marker = concat!("redirect-head-", "fixture-value");
        let foreign_marker = concat!("foreign-head-", "fixture-value");
        let (received_tx, received_rx) = channel();
        let (release_tx, release_rx) = channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 2048];
            while request.len() < 32768 && !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&buf[..n]);
            }
            assert!(request.ends_with(b"\r\n\r\n"));
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("HEAD /refused HTTP/1.1\r\n"));
            assert!(!request.to_ascii_lowercase().contains("x-key:") && !request.contains(marker));
            received_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            write!(stream, "HTTP/1.1 403 Forbidden\r\nx-request-id: {marker}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let (base, asked) = serve_recorded(vec![
            format!("HTTP/1.1 302 Found\r\nLocation: {other}/refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
        ]);
        let binding = logins::activate(&base, "redirect-head", Method::Header("X-Key".into()), marker, true).unwrap();
        let foreign = logins::activate(&other, "foreign-head", Method::Header("X-Key".into()), foreign_marker, true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/start")).unwrap();
        let history = History::default();
        let _scope = history.enter();
        let capture = Capture::current();
        let worker = std::thread::spawn(move || {
            let _scope = capture.enter();
            native::head_with(&native::agent(), &url)
        });
        let request = asked.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(request.to_ascii_lowercase().contains(&format!("x-key: {marker}\r\n")));
        received_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(logins::deactivate(&binding));
        release_tx.send(()).unwrap();
        // Other parallel tests can register short credentials that scrub ordinary message
        // words. Check the failure status here and its structured diagnostic status below.
        assert!(worker.join().unwrap().unwrap_err().contains("403"));
        server.join().unwrap();
        let records = history.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].network.as_ref().unwrap().status, Some(403));
        let text = format!("{records:?}\n{}", history.report(Filter::All));
        assert!(text.contains("403"));
        assert!(!text.contains(marker) && !text.contains("x-request-id") && !text.contains(foreign_marker));
        assert!(logins::deactivate(&foreign));
    }

    /// GET keeps refusals private after an authenticated redirect, even after login revocation.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn delayed_get_refusal_after_cross_origin_redirect_is_status_only() {
        if isolate_cache_fixture("cache::tests::delayed_get_refusal_after_cross_origin_redirect_is_status_only") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::failure::Reason;
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Capture, Filter, History};
        use std::io::Write;
        use std::sync::mpsc::channel;
        use std::time::Duration;

        for revoke in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let other = format!("http://{}", listener.local_addr().unwrap());
            let marker = concat!("redirect-get-", "fixture-value");
            let body = format!("private refusal echoed {marker}");
            let response = format!(
                "HTTP/1.1 403 Forbidden\r\nx-request-id: {marker}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let (received_tx, received_rx) = channel();
            let (release_tx, release_rx) = channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                assert!(request.starts_with("GET /refused HTTP/1.1\r\n"), "{request}");
                assert!(!request.to_ascii_lowercase().contains("x-key:") && !request.contains(marker), "{request}");
                received_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                stream.write_all(response.as_bytes()).unwrap();
            });
            let (base, asked) = serve_recorded(vec![
                format!("HTTP/1.1 302 Found\r\nLocation: {other}/refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
            ]);
            let binding = logins::activate(&base, "redirect-get", Method::Header("X-Key".into()), marker, true).unwrap();
            let plain = format!("{base}/start");
            let url = logins::bind(&binding, &plain).unwrap();
            let history = History::default();
            let _scope = history.enter();
            let capture = Capture::current();
            let worker = std::thread::spawn(move || {
                let _scope = capture.enter();
                native::get_detailed(&native::agent(), &url)
            });
            let request = asked.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(request.to_ascii_lowercase().contains(&format!("x-key: {marker}\r\n")), "{request}");
            received_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if revoke {
                assert!(logins::deactivate(&binding));
            }
            release_tx.send(()).unwrap();
            let failure = worker.join().unwrap().unwrap_err();
            server.join().unwrap();
            assert!(failure.answer.is_none(), "{failure:?}");
            if revoke {
                assert!(failure.message.contains("no longer active"), "{failure:?}");
            } else {
                assert_eq!(failure.reason, Reason::Status(403));
                assert_eq!(failure.message, "http status: 403");
                assert!(logins::deactivate(&binding));
            }
            let records = network_records(&history, &plain);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].network.as_ref().unwrap().status, Some(403));
            assert!(records[0].details.is_empty(), "{records:?}");
            let text = format!("{failure:?}\n{records:?}\n{}", history.report(Filter::All));
            for private in [marker, "x-request-id", "private refusal echoed", binding.as_str()] {
                assert!(!text.contains(private), "{private} reached the failure or diagnostics: {text}");
            }
        }

        // A genuinely anonymous redirect still retains useful refusal headers and body.
        let body = "useful anonymous refusal";
        let (other, asked) = serve_recorded(vec![
            format!(
                "HTTP/1.1 403 Forbidden\r\nx-request-id: anonymous-trace-8430\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        ]);
        let base =
            serve(vec![format!("HTTP/1.1 302 Found\r\nLocation: {other}/refused\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")]);
        let url = format!("{base}/anonymous");
        let history = History::default();
        let _scope = history.enter();
        let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
        let request = asked.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(request.starts_with("GET /refused HTTP/1.1\r\n"), "{request}");
        assert!(!request.to_ascii_lowercase().contains("x-key:"), "{request}");
        assert_eq!(failure.reason, Reason::Status(403));
        assert_eq!(failure.excerpt(), Some(body));
        assert!(
            failure.answer.as_ref().unwrap().headers.iter().any(|(name, value)| name == "x-request-id" && value == "anonymous-trace-8430")
        );
        let records = network_records(&history, &url);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].network.as_ref().unwrap().status, Some(403));
        assert!(records[0].details.contains("x-request-id: anonymous-trace-8430"), "{records:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn delayed_rejected_redirect_after_revocation_does_not_record_login() {
        if isolate_cache_fixture("cache::tests::delayed_rejected_redirect_after_revocation_does_not_record_login") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Capture, Filter, History};
        use std::io::Write;
        use std::sync::mpsc::channel;
        use std::time::Duration;

        let marker = concat!("redirect-rejection-", "fixture-value");
        let destination = format!("ftp://example.com/{marker}");
        let response = format!("HTTP/1.1 302 Found\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (received_tx, received_rx) = channel();
        let (release_tx, release_rx) = channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            assert!(request.to_ascii_lowercase().contains(&format!("x-key: {marker}\r\n")), "{request}");
            received_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            stream.write_all(response.as_bytes()).unwrap();
        });
        let binding = logins::activate(&base, "rejected-redirect", Method::Header("X-Key".into()), marker, true).unwrap();
        let plain = format!("{base}/start");
        let url = logins::bind(&binding, &plain).unwrap();
        let history = History::default();
        let _scope = history.enter();
        let capture = Capture::current();
        let worker = std::thread::spawn(move || {
            let _scope = capture.enter();
            native::get_detailed(&native::agent(), &url)
        });
        received_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(logins::deactivate(&binding));
        release_tx.send(()).unwrap();
        let failure = worker.join().unwrap().unwrap_err();
        server.join().unwrap();
        let records = network_records(&history, &plain);
        assert_eq!(records.len(), 1);
        let text = format!("{failure:?}\n{records:?}\n{}", history.report(Filter::All));
        assert!(!text.contains(marker), "credential reached failure or diagnostics: {text}");

        let (base, _) = serve_recorded(vec![
            format!("HTTP/1.1 302 Found\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes(),
        ]);
        let failure = native::get_detailed(&native::agent(), &format!("{base}/anonymous")).unwrap_err();
        assert!(failure.message.contains(&destination), "{failure:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logins_head_and_post_carry_the_login() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (base, asked) = serve_recorded(vec![answer.clone(), answer]);
        let binding = logins::activate(&base, "head-post", Method::Header("X-Service-Key".into()), "head/post secret", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data?key=a%2Fb")).unwrap();
        let agent = native::agent();
        native::head_with(&agent, &url).unwrap();
        assert!(native::post_with(&agent, &url, "{}").unwrap().is_empty());
        for (method, request) in ["HEAD", "POST"].into_iter().zip(asked.iter().take(2)) {
            assert!(request.starts_with(&format!("{method} /data?key=a%2Fb HTTP/1.1\r\n")), "{request}");
            assert!(request.to_ascii_lowercase().contains("x-service-key: head/post secret\r\n"));
        }
        assert!(logins::deactivate(&binding));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn live_connection_bindings_separate_requests_and_cache_entries() {
        #[cfg(not(target_arch = "wasm32"))]
        if isolate_cache_fixture("cache::tests::live_connection_bindings_separate_requests_and_cache_entries") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec();
        let (base, asked) = serve_recorded(vec![answer.clone(), answer.clone(), answer]);
        let raw = format!("{base}/same");
        let a = logins::activate(&base, "session-a/connection-a", Method::Header("X-Key".into()), "a", true).unwrap();
        let b = logins::activate(&base, "session-b/connection-b", Method::Header("X-Key".into()), "b", true).unwrap();
        let ua = logins::bind(&a, &raw).unwrap();
        let ub = logins::bind(&b, &raw).unwrap();
        for url in [&ua, &ub, &raw] {
            native::get(&native::agent(), url, &[]).unwrap();
        }
        let requests: Vec<_> = asked.iter().take(3).map(|r| r.to_ascii_lowercase()).collect();
        assert!(requests[0].contains("x-key: a\r\n"));
        assert!(requests[1].contains("x-key: b\r\n"));
        assert!(!requests[2].contains("x-key:"));
        store(&ua, Entry::Ready(Arc::new(Payload::Json(serde_json::json!({"a": 1}))), 64, None));
        assert!(peek(&ua).is_some());
        assert!(peek(&ub).is_none() && peek(&raw).is_none());
        assert!(logins::deactivate(&a));
        assert!(peek(&ua).is_none());
        assert!(matches!(get(&ua, Want::Json), State::Failed(_)));
        let replacement = logins::activate(&base, "session-a/connection-a", Method::Header("X-Key".into()), "new", true).unwrap();
        assert!(logins::apply(&ua).is_err());
        assert!(logins::apply(&ub).unwrap().is_some());
        assert!(logins::deactivate(&replacement));
        assert!(logins::deactivate(&b));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logout_during_pending_download_discards_old_authenticated_body() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let binding =
            logins::activate(&base, "pending-session/connection", Method::Header("X-Key".into()), "pending-secret", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/pending")).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase().contains("x-key: pending-secret"));
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nold-body").unwrap();
        });
        let worker_url = url.clone();
        let worker = std::thread::spawn(move || native::get(&native::agent(), &worker_url, &[]));
        started_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(logins::deactivate(&binding));
        let replacement =
            logins::activate(&base, "pending-session/connection", Method::Header("X-Key".into()), "replacement-secret", true).unwrap();
        let replacement_url = logins::bind(&replacement, &format!("{base}/pending")).unwrap();
        assert_ne!(url, replacement_url);
        release_tx.send(()).unwrap();
        assert!(worker.join().unwrap().is_err());
        store(&url, Entry::Ready(Arc::new(Payload::Json(serde_json::json!({"old": true}))), 64, None));
        assert!(peek(&url).is_none());
        assert!(matches!(get(&url, Want::Json), State::Failed(_)));
        assert!(peek(&replacement_url).is_none());
        assert!(logins::apply(&replacement_url).unwrap().is_some());
        assert!(logins::deactivate(&replacement));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn derived_style_tilejson_sprite_and_feature_requests_carry_the_binding() {
        #[cfg(not(target_arch = "wasm32"))]
        if isolate_cache_fixture("cache::tests::derived_style_tilejson_sprite_and_feature_requests_carry_the_binding") {
            return;
        }
        let _turn = crate::cache::turn();
        use crate::{
            logins::{self, Method},
            source,
            style::Source,
            template,
        };
        let style = serde_json::json!({
            "version": 8, "sprite": "./sprite",
            "sources": {"roads": {"type": "vector", "url": "./tiles.json"}}, "layers": []
        });
        let tilejson = serde_json::json!({"tiles": ["./tile/{z}/{x}/{y}.pbf"]});
        let answer =
            |body: String| format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes();
        // Answered by path, for as many connections as come: a test running at once may clear the
        // shared cache, and resolving then fetches the style again in the background, so the
        // requests are neither five nor in a fixed order.
        let (base, asked) = serve_by_path(move |path| {
            if path.starts_with("/style.json") {
                answer(style.to_string())
            } else if path.starts_with("/tiles.json") {
                answer(tilejson.to_string())
            } else {
                answer("{}".into())
            }
        });
        let binding =
            logins::activate(&base, "derived-style", Method::Header("X-Service-Key".into()), "derived-style-secret", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/style.json")).unwrap();
        let tilejson_url = template::join(&url, "./tiles.json");
        // Seed asynchronous style resolution with the two documents already fetched.
        let mut documents = Vec::new();
        for address in [&url, &tilejson_url] {
            let bytes = native::get(&native::agent(), address, &[]).unwrap();
            documents.push((address.clone(), serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(), bytes.len()));
        }
        let spec = source::Spec {
            kind: source::Kind::Style,
            url: url.clone(),
            subdomains: vec![],
            min_zoom: 0,
            max_zoom: 22,
            tile_size: 256,
            tms: false,
            attribution: String::new(),
            layers: vec![],
            style_layers: String::new(),
            hidden_layers: vec![],
            nearest: false,
        };
        let mut resolved = None;
        for _ in 0..200 {
            for (address, json, len) in &documents {
                store(address, Entry::Ready(Arc::new(Payload::Json(json.clone())), *len, None));
            }
            if let source::Resolve::Ready(r) = source::resolve(&spec) {
                resolved = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for bound style resolution
        }
        let resolved = resolved.expect("style must resolve from fetched documents");
        let Source::Vector { tiles, .. } = &resolved.style.sources[0].1 else { panic!("vector source") };
        let tile = template::expand(&tiles[0], template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
        native::get(&native::agent(), &tile, &[]).unwrap();
        assert_eq!(resolved.sprites.len(), 1);
        let sprite = &resolved.sprites[0].1;
        native::get(&native::agent(), &format!("{sprite}.json"), &[]).unwrap();
        let info = rustgis_data::ogc::FeatureInfo {
            url: template::join(&url, "./info"),
            layer: "roads".into(),
            version: "1.3.0".into(),
            formats: ["application/json".to_string()].into(),
            ..Default::default()
        };
        native::get(&native::agent(), &info.request(0.0, 0.0, 10.0).unwrap(), &[]).unwrap();
        // Every request sent so far, background fetches included. Each of the test's own requests
        // was sent on before its answer came back, so all of them are among these.
        let requests: Vec<String> = asked.try_iter().collect();
        assert!(requests.len() >= 5);
        for request in &requests {
            assert!(request.to_ascii_lowercase().contains("x-service-key: derived-style-secret\r\n"));
            assert!(!request.contains("rustgis-login:"));
        }
        assert!(logins::deactivate(&binding));
        assert!(matches!(source::resolve(&spec), source::Resolve::Failed(_)));
        assert!(matches!(crate::sprite::load(&resolved.sprites, false), crate::sprite::Load::Failed));
        assert!(crate::pmtiles::info(&url).is_err());
        assert!(crate::cog::info(&url).is_err());
    }

    /// The last bytes from a store that serves ranges but answers `bytes=-n` with 501 (GitHub's
    /// release files, on Azure storage): the file's length from a one-byte range, then the last
    /// bytes by their place.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_last_bytes_come_from_a_store_without_suffix_ranges() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let range = head.lines().find_map(|l| l.strip_prefix("range: ")).unwrap_or("").trim().to_string();
                seen.lock().unwrap().push(range.clone());
                let answer = match range.as_str() {
                    "bytes=-4" => "HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    "bytes=0-0" => {
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\nContent-Length: 1\r\nConnection: close\r\n\r\n0"
                            .to_string()
                    }
                    "bytes=6-9" => {
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\n6789"
                            .to_string()
                    }
                    _ => "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        let agent = native::agent();
        let got = native::get_detailed(&agent, &format!("http://{addr}/f.parquet{TAIL}4")).unwrap();
        assert_eq!(got, b"6789");
        assert_eq!(*asked.lock().unwrap(), ["bytes=-4", "bytes=0-0", "bytes=6-9"]);
    }

    /// The last bytes from a store that ignores `bytes=-n` and sends the whole file, but serves
    /// other ranges (Azure Blob storage, read without a sign-in): asked for again by their place,
    /// from the length that answer gives. Without a length, the store is one without ranges.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_last_bytes_come_from_a_store_that_ignores_suffix_ranges() {
        use std::io::Write;
        let _turn = turn();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let head = read_request(&mut stream).to_ascii_lowercase();
                let range = head.lines().find_map(|l| l.strip_prefix("range: ")).unwrap_or("").trim().to_string();
                let answer = if range == "bytes=6-9" {
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\n6789"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789"
                };
                let _ = stream.write_all(answer.as_bytes());
                asked.push(range);
            }
            asked
        });
        let agent = native::agent();
        assert_eq!(native::get_detailed(&agent, &format!("http://{addr}/f.parquet{TAIL}4")).unwrap(), b"6789");
        assert_eq!(server.join().unwrap(), ["bytes=-4", "bytes=6-9"]);
        // A file no longer than what was asked for is the answer, without another request.
        for body in ["abc", "rust"] {
            let base = serve(vec![format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())]);
            assert_eq!(native::get_detailed(&agent, &format!("{base}/f.parquet{TAIL}4")).unwrap(), body.as_bytes());
        }
        let base = serve(vec!["HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789".into()]);
        let f = native::get_detailed(&agent, &format!("{base}/f.parquet{TAIL}4")).unwrap_err();
        assert!(f.message.contains(super::NO_RANGES), "{}", f.message);
    }

    /// The one-byte range asked for a file's length: redirected, it is asked for again where it
    /// leads; refused, the refusal's status is kept; answered whole, the server has no ranges.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_length_asked_for_follows_redirects_and_keeps_refusals() {
        let _turn = turn();
        let no_suffix = "HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        let agent = native::agent();
        let base = serve(vec![
            no_suffix.clone(),
            "HTTP/1.1 302 Found\r\nLocation: /g.parquet\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/10\r\nContent-Length: 1\r\nConnection: close\r\n\r\n0".into(),
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nContent-Length: 4\r\nConnection: close\r\n\r\n6789".into(),
        ]);
        assert_eq!(native::get_detailed(&agent, &format!("{base}/f.parquet{TAIL}4")).unwrap(), b"6789");
        let base = serve(vec![no_suffix.clone(), "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()]);
        let f = native::get_detailed(&agent, &format!("{base}/f.parquet{TAIL}4")).unwrap_err();
        assert_eq!(f.status(), Some(404), "{}", f.message);
        let base = serve(vec![no_suffix, "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789".into()]);
        let f = native::get_detailed(&agent, &format!("{base}/f.parquet?token=private-range-token{TAIL}4")).unwrap_err();
        assert!(f.message.contains(super::NO_RANGES), "{}", f.message);
        assert!(!f.message.contains("private-range-token"), "{}", f.message);
        assert!(rustgis_data::diagnostics::redact(&f.message).contains(super::NO_RANGES), "{}", f.message);
        // More last bytes asked for than the file holds: the whole file.
        let base = serve(vec![
            "HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/3\r\nContent-Length: 1\r\nConnection: close\r\n\r\na".into(),
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/3\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc".into(),
        ]);
        assert_eq!(native::get_detailed(&agent, &format!("{base}/f.parquet{TAIL}4")).unwrap(), b"abc");
        // The length as a Content-Range gives it, when it does.
        assert_eq!(native::content_range_total("bytes 0-0/1234"), Some(1234));
        assert_eq!(native::content_range_total("bytes 0-0/ 10 "), Some(10));
        for unknown in ["bytes 0-0/*", "bytes 0-0/0", "bytes 0-0", "bytes 0-0/-5", ""] {
            assert_eq!(native::content_range_total(unknown), None, "{unknown}");
        }
    }

    /// A 206's `Content-Range` against the octets asked for (#4126): another first octet, a span
    /// past the last, an inverted one, or one stopping short while the file goes on is named; the
    /// same span, or one ending at the file's end or with its length unknown, isn't. No header,
    /// or one that can't be read (`*`, another unit), says nothing against it.
    #[test]
    fn a_partial_answer_for_other_octets_is_named() {
        let asked = (0, 9);
        assert_eq!(
            super::other_octets(asked, Some("bytes 10-19/100")).as_deref(),
            Some("the server answered octets 10-19, not the 0-9 asked for")
        );
        assert_eq!(
            super::other_octets(asked, Some("bytes 0-19/100")).as_deref(),
            Some("the server answered octets 0-19, not the 0-9 asked for")
        );
        assert_eq!(
            super::other_octets((88, 175), Some(" bytes 0-87/176 ")).as_deref(),
            Some("the server answered octets 0-87, not the 88-175 asked for")
        );
        assert_eq!(
            super::other_octets(asked, Some("bytes 0-5/100")).as_deref(),
            Some("the server answered octets 0-5, not the 0-9 asked for")
        );
        assert_eq!(
            super::other_octets((9, 20), Some("bytes 9-0/100")).as_deref(),
            Some("the server answered octets 9-0, not the 9-20 asked for")
        );
        assert_eq!(
            super::other_octets(asked, Some("Bytes 10-19/100")).as_deref(),
            Some("the server answered octets 10-19, not the 0-9 asked for")
        );
        for same in [
            "bytes 0-9/100",
            "BYTES 0-9/100",
            "bytes 0-9/*",
            "bytes 0-5/6",
            "bytes 0-5/*",
            "bytes 0-5",
            "bytes */100",
            "items 0-9/100",
            "bytes 0-x/100",
            "",
        ] {
            assert_eq!(super::other_octets(asked, Some(same)), None, "{same}");
        }
        assert_eq!(super::other_octets(asked, None), None);
    }

    /// The same for the last octets (#4590): a span that doesn't end at the file's, holds more
    /// than asked for, is inverted, or holds fewer without being the whole file is named; with the
    /// file's length unknown, where the span ends isn't. Either part goes to its own check.
    #[test]
    fn a_partial_answer_for_other_last_octets_is_named() {
        for (other, span) in [
            ("bytes 0-3/10", "0-3"),
            ("bytes 5-8/10", "5-8"),
            ("bytes 5-9/10", "5-9"),
            ("bytes 0-9/10", "0-9"),
            ("bytes 8-9/10", "8-9"),
            ("bytes 0-2/10", "0-2"),
            ("bytes 9-6/10", "9-6"),
            ("bytes 0-9/*", "0-9"),
            ("bytes 8-9/*", "8-9"),
            ("bytes 0-18446744073709551615/10", "0-18446744073709551615"),
        ] {
            let said = format!("the server answered octets {span}, not the last 4 asked for");
            assert_eq!(super::other_tail(4, Some(other)), Some(said.clone()), "{other}");
            assert_eq!(super::other_part(None, Some(4), Some(other)), Some(said), "{other}");
        }
        for same in ["bytes 6-9/10", "bytes 0-3/4", "bytes 0-2/3", "bytes 6-9/*", "bytes 0-1/*", "bytes */10", "items 0-3/10", ""] {
            assert_eq!(super::other_tail(4, Some(same)), None, "{same}");
        }
        assert_eq!(super::other_tail(4, None), None);
        assert_eq!(super::other_part(Some((6, 9)), None, Some("bytes 6-9/10")), None);
        assert_eq!(super::other_part(None, None, Some("bytes 0-3/10")), None);
        assert_eq!(super::part_len(None, None, None, None), None);
        for (range, tail) in [(Some((0, 3)), None), (None, Some(4))] {
            let len = |content_range, content_length| super::part_len(range, tail, content_range, content_length);
            for header in [Some("bytes 0-1/10"), Some("bytes 0-3/*"), Some("bytes 6-9/10"), None] {
                assert_eq!(len(header, None), Some(4), "{header:?}");
            }
            // The whole file, or what may be it, decoded: not where it sends more than was asked for.
            assert_eq!((len(Some("bytes 0-1/2"), None), len(Some("bytes 0-1/2"), Some(2)), len(None, Some(2))), (None, None, None));
            assert_eq!((len(Some("bytes 0-1/2"), Some(5)), len(None, Some(5))), (Some(4), Some(4)));
        }
        assert_eq!(super::part_len(Some((6, 9)), None, None, Some(2)), Some(4));
        // What it holds against what it names; for the whole file, what it says it sends.
        let said = Some("the server answered 2 octets, not all of the 6-9 it says it did".to_string());
        for cut in ["bytes 6-9/10", "bytes 6-9/*"] {
            assert_eq!(super::short_part(Some(cut), None, 2), said, "{cut}");
            assert_eq!(super::short_part(Some(cut), None, 4), None, "{cut}");
        }
        assert!(super::short_part(Some("bytes 0-3/10"), Some(4), 2).is_some());
        for header in [Some("bytes 0-3/4"), Some("bytes */10"), None] {
            assert_eq!(super::short_part(header, None, 2), None, "{header:?}");
        }
        // Gzipped: as it is stored (4 octets that decode to 2), or as it is sent (4 in 2).
        assert_eq!(super::short_part(Some("bytes 0-3/4"), Some(4), 2), None);
        assert_eq!(super::short_part(Some("bytes 0-3/4"), Some(2), 4), None);
        assert!(
            super::short_part(Some("bytes 0-3/4"), Some(2), 2).is_some_and(|why| why.contains("answered 2 octets, not all of the 0-3"))
        );
    }

    /// On the desktop too, a 206 that stops before the range asked for while the file goes on is
    /// refused, the octets it holds named (#4126); one that stops at the file's end is read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_partial_answer_stopping_short_is_refused() {
        let _turn = turn();
        let agent = native::agent();
        let base = serve(vec![
            "HTTP/1.1 206 Partial Content
Content-Range: bytes 0-5/100
Content-Length: 6
Connection: close

012345"
                .into(),
            "HTTP/1.1 206 Partial Content
Content-Range: bytes 0-5/6
Content-Length: 6
Connection: close

012345"
                .into(),
        ]);
        let f = native::get_detailed(&agent, &format!("{base}/f.bin{RANGE}0-9")).unwrap_err();
        assert!(f.message.ends_with("the server answered octets 0-5, not the 0-9 asked for"), "{}", f.message);
        assert_eq!(native::get_detailed(&agent, &format!("{base}/f.bin{RANGE}0-9")).unwrap(), b"012345");
    }

    /// A 206 for the last bytes asked for that holds other octets is refused, the octets it names
    /// said (#4590): the file's first bytes, more than asked for, or the last bytes short of those
    /// asked for (read as the whole file before). The last bytes, the whole of a shorter file, and
    /// an answer that doesn't say which octets it holds are read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_partial_answer_for_other_last_bytes_is_refused() {
        let _turn = turn();
        let agent = native::agent();
        let asked = |range: &str, body: &str| {
            let base = serve(vec![format!(
                "HTTP/1.1 206 Partial Content\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )]);
            native::get_detailed(&agent, &format!("{base}/f.bin{TAIL}4")).map_err(|f| f.message.replace(&base, ""))
        };
        for (range, body, said) in [
            ("Content-Range: bytes 0-3/10\r\n", "0123", "/f.bin: the server answered octets 0-3, not the last 4 asked for"),
            ("Content-Range: bytes 4-9/10\r\n", "456789", "/f.bin: the server answered octets 4-9, not the last 4 asked for"),
            ("Content-Range: bytes 8-9/10\r\n", "89", "/f.bin: the server answered octets 8-9, not the last 4 asked for"),
        ] {
            assert_eq!(asked(range, body).unwrap_err(), said, "{range}");
        }
        for (range, body) in [
            ("Content-Range: bytes 6-9/10\r\n", "6789"),
            ("Content-Range: bytes 0-2/3\r\n", "012"),
            ("Content-Range: bytes 6-9/*\r\n", "6789"),
            ("", "6789"),
        ] {
            assert_eq!(asked(range, body).unwrap(), body.as_bytes(), "{range}");
        }
    }

    /// A 206 whose body is longer than the octets asked for is refused, whatever its
    /// `Content-Range` says (#4590), and read one byte past them, no further; past the fetch's own
    /// limit it is too large, as before.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_partial_answer_longer_than_asked_is_refused() {
        use std::io::{Read, Write};
        let _turn = turn();
        let agent = native::agent();
        let answer = |range: &str, body: &str| {
            format!("HTTP/1.1 206 Partial Content\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        };
        for (range, marked, said) in [
            ("Content-Range: bytes 2-5/10\r\n", format!("{RANGE}2-5"), "more octets than the 2-5 asked for"),
            ("", format!("{RANGE}2-5"), "more octets than the 2-5 asked for"),
            ("Content-Range: bytes 6-9/10\r\n", format!("{TAIL}4"), "more octets than the last 4 asked for"),
            ("", format!("{TAIL}4"), "more octets than the last 4 asked for"),
            ("Content-Range: bytes 0-3/4\r\n", format!("{TAIL}4"), "more octets than the last 4 asked for"),
            ("Content-Range: bytes 0-3/4\r\n", format!("{RANGE}0-3"), "more octets than the 0-3 asked for"),
        ] {
            let base = serve(vec![answer(range, "2345X"), answer(range, "2345")]);
            let f = native::get_detailed(&agent, &format!("{base}/f.bin{marked}")).unwrap_err();
            assert_eq!(f.message, format!("{base}/f.bin: the server answered {said}"), "{range}");
            assert_eq!(native::get_detailed(&agent, &format!("{base}/f.bin{marked}")).unwrap(), b"2345", "{range}");
        }
        // At the fetch's own limit too, the octets asked for are what it went past; past a smaller
        // limit, the limit is.
        let base = serve(vec![answer("", "2345X"), answer("", "2345X")]);
        let e = native::get(&agent, &format!("{}{RANGE}2-5", download_address(&format!("{base}/f.bin"), 4)), &[]).unwrap_err();
        assert_eq!(e, format!("{base}/f.bin: the server answered more octets than the 2-5 asked for"));
        let e = native::get(&agent, &format!("{}{RANGE}2-5", download_address(&format!("{base}/f.bin"), 3)), &[]).unwrap_err();
        assert_eq!(e, "larger than 3 bytes");
        // A file stored gzipped and answered whole, its range counted in the 24 octets it takes, is
        // read whatever it decodes to: 200 here. Its first 20 octets alone aren't.
        let gzip: [u8; 24] = [31, 139, 8, 0, 0, 0, 0, 0, 2, 10, 171, 168, 24, 30, 0, 0, 166, 107, 203, 126, 200, 0, 0, 0];
        let mut response = b"HTTP/1.1 206 Partial Content\r\nContent-Encoding: gzip\r\nContent-Range: bytes 0-23/24\r\nContent-Length: 24\r\nConnection: close\r\n\r\n".to_vec();
        response.extend_from_slice(&gzip);
        let base = serve_bytes(vec![response; 4]);
        for part in [format!("{RANGE}0-199"), format!("{TAIL}200"), format!("{RANGE}0-99"), format!("{TAIL}100")] {
            assert_eq!(native::get(&agent, &format!("{base}/f.bin{part}"), &[]).unwrap(), [b'x'; 200], "{part}");
        }
        let mut cut = b"HTTP/1.1 206 Partial Content\r\nContent-Encoding: gzip\r\nContent-Range: bytes 0-19/24\r\nContent-Length: 20\r\nConnection: close\r\n\r\n".to_vec();
        cut.extend_from_slice(&gzip[..20]);
        let base = serve_bytes(vec![cut]);
        let e = native::get(&agent, &format!("{base}/f.bin{RANGE}0-19"), &[]).unwrap_err();
        assert_eq!(e, format!("{base}/f.bin: the server answered more octets than the 0-19 asked for"));
        // An answer said to be far longer is refused once one byte past the octets asked for is in:
        // the server sends no more than that, and waits for the connection to close.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-65535/99999999\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                64 << 20
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&[0u8; 65537]).unwrap();
            // Only so a client that never closes fails the test rather than hang it.
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.read(&mut [0u8; 1]);
        });
        let e = native::get(&agent, &format!("{DOWNLOAD}http://{addr}/a.tif{RANGE}0-65535"), &[]).unwrap_err();
        assert!(e.ends_with("the server answered more octets than the 0-65535 asked for"), "{e}");
        server.join().unwrap();
    }

    /// A 206 holding fewer octets than its `Content-Range` names is refused, however its body ends,
    /// unless it names the whole file (#4590): the last bytes cut short were read as a whole,
    /// shorter file. All the octets named are read, gzipped on their way too, as is a whole file
    /// gzipped to more than it holds.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_partial_answer_shorter_than_it_says_is_refused() {
        let _turn = turn();
        let agent = native::agent();
        for marked in [format!("{TAIL}4"), format!("{RANGE}6-9"), format!("{RANGE}6-12")] {
            for (framing, cut, all) in [
                ("length", "Content-Length: 2\r\n\r\n67", "Content-Length: 4\r\n\r\n6789"),
                (
                    "chunked",
                    "Transfer-Encoding: chunked\r\n\r\n2\r\n67\r\n0\r\n\r\n",
                    "Transfer-Encoding: chunked\r\n\r\n4\r\n6789\r\n0\r\n\r\n",
                ),
                ("close", "\r\n67", "\r\n6789"),
            ] {
                let head = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nConnection: close\r\n";
                let base = serve(vec![format!("{head}{cut}"), format!("{head}{all}")]);
                let url = format!("{base}/f.bin{marked}");
                let e = native::get(&agent, &url, &[]).unwrap_err();
                let said = format!("{base}/f.bin: the server answered 2 octets, not all of the 6-9 it says it did");
                assert_eq!(e, said, "{marked} {framing}");
                assert_eq!(native::get(&agent, &url, &[]).unwrap(), b"6789", "{marked} {framing}");
            }
        }
        // The whole file, whose `Content-Length` says it is cut short.
        for marked in [format!("{RANGE}0-9"), format!("{RANGE}0-99"), format!("{TAIL}30")] {
            let head = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-9/10\r\nConnection: close\r\n";
            let base = serve(vec![format!("{head}Content-Length: 5\r\n\r\n01234"), format!("{head}Content-Length: 10\r\n\r\n0123456789")]);
            let url = format!("{base}/f.bin{marked}");
            let said = format!("{base}/f.bin: the server answered 5 octets, not all of the 0-9 it says it did");
            assert_eq!(native::get(&agent, &url, &[]), Err(said), "{marked}");
            assert_eq!(native::get(&agent, &url, &[]).unwrap(), b"0123456789", "{marked}");
        }
        // 200 "x" gzipped to 24 octets as they are sent, and a file stored as "ab" gzipped to 22.
        let sent: [u8; 24] = [31, 139, 8, 0, 0, 0, 0, 0, 2, 10, 171, 168, 24, 30, 0, 0, 166, 107, 203, 126, 200, 0, 0, 0];
        let stored: [u8; 22] = [31, 139, 8, 0, 0, 0, 0, 0, 2, 10, 75, 76, 2, 0, 109, 72, 131, 158, 2, 0, 0, 0];
        for (gzip, range, part, read) in
            [(&sent[..], "0-199/900", format!("{RANGE}0-199"), "x".repeat(200)), (&stored[..], "0-21/22", format!("{TAIL}30"), "ab".into())]
        {
            let mut response = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Encoding: gzip\r\nContent-Range: bytes {range}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                gzip.len()
            )
            .into_bytes();
            response.extend_from_slice(gzip);
            assert_eq!(
                native::get(&agent, &format!("{}/f.bin{part}", serve_bytes(vec![response])), &[]).unwrap(),
                read.as_bytes(),
                "{range}"
            );
        }
    }

    /// A range from the start answered whole (200) is read one byte past the range, no further
    /// (#3936): a longer file is refused as a server without ranges before it all comes, and one
    /// that fits in the range is the answer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_range_answered_whole_reads_no_further_than_the_range() {
        use std::io::Write;
        const BODY: usize = 64 << 20;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_request(&mut stream);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {BODY}\r\nConnection: close\r\n\r\n");
            let chunk = [0u8; 64 << 10];
            let mut sent = 0;
            while sent < BODY && stream.write_all(&chunk).is_ok() {
                sent += chunk.len();
            }
            sent
        });
        let agent = native::agent();
        let e = native::get(&agent, &format!("{DOWNLOAD}http://{addr}/a.tif{RANGE}0-65535"), &[]).unwrap_err();
        assert!(e.contains(super::NO_RANGES), "{e}");
        // What the socket buffers hold, at most: far less than the body the server offered.
        let sent = server.join().unwrap();
        assert!(sent < BODY / 4, "{sent} of {BODY} bytes sent");
        // A file no longer than the range is the answer.
        for body in ["abc", "rust"] {
            let base = serve(vec![format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())]);
            assert_eq!(native::get(&agent, &format!("{base}/a.tif{RANGE}0-3"), &[]).unwrap(), body.as_bytes());
        }
        let base = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nrusty".into()]);
        assert!(native::get(&agent, &format!("{base}/a.tif{RANGE}0-3"), &[]).unwrap_err().contains(super::NO_RANGES));
        // Gzipped and stored (level 0), the file takes more wire bytes than the range: still the answer.
        let data: Vec<u8> = (0..95u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        let zip = rustgis_data::zip::write(&[("body".into(), data.clone())]).unwrap();
        let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
        gzip.extend(miniz_oxide::deflate::compress_to_vec(&data, 0));
        gzip.extend_from_slice(&zip[14..18]);
        gzip.extend_from_slice(&(data.len() as u32).to_le_bytes());
        assert!(gzip.len() > 102, "{} wire bytes", gzip.len());
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", gzip.len())
                .into_bytes();
        response.extend_from_slice(&gzip);
        assert_eq!(native::get(&agent, &format!("{}/a.tif{RANGE}0-99", serve_bytes(vec![response])), &[]).unwrap(), data);
    }

    /// The last bytes of a longer file answered whole (200), by their count and again by their
    /// place, are refused as from a server without ranges, and neither answer is read whole
    /// (#5216: a zip's tail, asked for a window of one of its members).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_last_bytes_answered_whole_read_no_further_than_asked() {
        use std::io::Write;
        let _turn = turn();
        // Larger than any socket buffers: Linux lets a loopback connection's grow to tens of MiB
        // (`tcp_rmem`, `tcp_wmem`), so a quarter of this is past what they can hold. The server
        // stops when the connection closes, so the size costs nothing when the fetch refuses.
        const BODY: usize = 256 << 20;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Asked twice: for the last bytes by their count, then by their place.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let head = read_request(&mut stream).to_ascii_lowercase();
                let range = head.lines().find_map(|l| l.strip_prefix("range: ")).unwrap_or("").trim().to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {BODY}\r\nConnection: close\r\n\r\n");
                let chunk = [0u8; 64 << 10];
                let mut sent = 0;
                while sent < BODY && stream.write_all(&chunk).is_ok() {
                    sent += chunk.len();
                }
                if tx.send((range, sent)).is_err() {
                    return;
                }
            }
        });
        let e = native::get(&native::agent(), &format!("{DOWNLOAD}http://{addr}/a.zip{TAIL}65536"), &[]).unwrap_err();
        assert!(e.contains(super::NO_RANGES), "{e}");
        // What the socket buffers hold, at most: far less than the body the server offered.
        for asked in ["bytes=-65536".to_string(), format!("bytes={}-{}", BODY - 65536, BODY - 1)] {
            let (range, sent) = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("asked for by count, then by place");
            assert_eq!(range, asked);
            assert!(sent < BODY / 4, "{sent} of {BODY} bytes sent");
        }
    }

    /// A refused request keeps who refused it (#509); the plain error reads as it always has.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_download_says_who_refused_it() {
        let _turn = turn();
        let page = "<html><head><title>Attention Required! | Cloudflare</title></head><body>Sorry, you have been blocked</body></html>";
        let blocked = format!(
            "HTTP/1.1 403 Forbidden\r\nServer: cloudflare\r\nCF-RAY: a4c9-BOG\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        let agent = native::agent();
        let base = serve(vec![blocked.clone(), blocked]);
        let f = native::get_detailed(&agent, &format!("{base}/MapServer?f=json")).unwrap_err();
        assert_eq!((f.status(), f.firewall(), f.excerpt()), (Some(403), Some("Cloudflare"), Some("Attention Required! | Cloudflare")));
        assert_eq!((f.url.as_str(), f.request_id()), (format!("{base}/MapServer?f=json").as_str(), Some("cf-ray a4c9-BOG".to_string())));
        assert!(f.user_agent().is_some_and(|u| u.starts_with("RustGIS/")));
        assert_eq!(native::get(&agent, &format!("{base}/x"), &[]).unwrap_err(), "http status: 403");
        // No server there: unreachable, not an answer.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let f = native::get_detailed(&agent, &format!("http://{closed}/x")).unwrap_err();
        assert_eq!(f.reason, crate::failure::Reason::Unreachable, "{}", f.message);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn follows_only_allowed_redirects() {
        let _turn = turn();
        let redirect = |to: &str| format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_string();
        let agent = native::agent();
        // Within the same server: followed.
        let base = serve(vec![redirect("/tile.png"), ok]);
        assert_eq!(native::get(&agent, &format!("{base}/old.png"), &[]).unwrap(), b"tile");
        // To a metadata address, or from HTTPS down to HTTP: refused.
        let base = serve(vec![redirect("http://169.254.169.254/latest/meta-data/")]);
        assert!(native::get(&agent, &format!("{base}/x"), &[]).unwrap_err().contains("never fetched"));
        // Too many.
        let base = serve((0..7).map(|_| redirect("/again")).collect());
        assert!(native::get(&agent, &format!("{base}/x"), &[]).unwrap_err().contains("too many"));
    }

    /// URL text inside a redirect query remains data on the same document and server.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn query_only_redirects_keep_the_document_origin() {
        let (base, asked) = serve_recorded(
            [
                "HTTP/1.1 302 Found\r\nLocation: ?next=https://other.example/tiles\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile",
            ]
            .into_iter()
            .map(|s| s.as_bytes().to_vec())
            .collect(),
        );
        let answer =
            native::fetch_answer(&native::agent(), &format!("{base}/style.json?old=1"), crate::address::Reach::Local, false, &[]).unwrap();
        assert_eq!(answer.bytes, b"tile");
        assert_eq!(answer.origin.url, format!("{base}/style.json?next=https://other.example/tiles"));
        assert_eq!(answer.origin.reach, crate::address::Reach::Local);
        assert!(asked.recv_timeout(std::time::Duration::from_secs(2)).unwrap().starts_with("GET /style.json?old=1 "));
        assert!(
            asked.recv_timeout(std::time::Duration::from_secs(2)).unwrap().starts_with("GET /style.json?next=https://other.example/tiles ")
        );
    }

    /// A redirected style/TileJSON must use its effective public origin, including from
    /// cache. The fixture routes synthetic public IPs only to its own loopback listener.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn redirected_documents_cannot_keep_a_local_allowance() {
        let _turn = turn();
        use crate::{
            address::Reach,
            source::{Kind, Resolve, Spec},
        };
        for kind in [Kind::Style, Kind::Vector] {
            let tiles = "http://{switch:127.0.0.1}/redirected-document/{z}/{x}/{y}";
            let doc = if kind == Kind::Style {
                serde_json::json!({"version": 8, "sources": {
                    "bad": {"type":"vector", "tiles":[tiles]},
                    "relative": {"type":"vector", "tiles":["tiles/{z}/{x}/{y}"]}
                }, "layers":[{"id":"bad", "type":"fill", "source":"bad", "source-layer":"l"}]})
            } else {
                serde_json::json!({"tiles":[tiles]})
            };
            let destination = "http://document.public.example/final/style.json";
            let base = serve(vec![
                format!("HTTP/1.1 302 Found\r\nLocation: {destination}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}", doc.to_string().len()),
            ]);
            let listener = base.strip_prefix("http://").unwrap().parse().unwrap();
            let agent = native::fixture_agent("203.0.113.1:80".parse().unwrap(), listener, false);
            let asked = format!("{base}/original.json");
            let fetched = native::fetch_answer(&agent, &asked, Reach::Local, false, &[]).unwrap();
            assert_eq!((&*fetched.origin.url, fetched.origin.reach), (destination, Reach::Public));
            let payload = decode(&fetched.bytes, Want::Json).unwrap();
            store(&asked, Entry::Ready(Arc::new(payload), 1024, Some(fetched.origin)));
            let spec = Spec {
                kind,
                url: asked,
                subdomains: Vec::new(),
                min_zoom: 0,
                max_zoom: 14,
                tile_size: 256,
                tms: false,
                attribution: String::new(),
                layers: Vec::new(),
                style_layers: String::new(),
                hidden_layers: Vec::new(),
                nearest: false,
            };
            let Resolve::Ready(resolved) = crate::source::resolve(&spec) else { panic!("the cached document must resolve") };
            if kind == Kind::Style {
                let relative = resolved.style.sources.iter().find(|(id, _)| id == "relative").unwrap();
                assert!(
                    matches!(&relative.1, crate::style::Source::Vector { tiles, .. } if tiles == &["http://document.public.example/final/tiles/{z}/{x}/{y}"])
                );
            }
            let sent = Arc::new(AtomicUsize::new(0));
            let observed = sent.clone();
            set_fetcher(move |_, done| {
                observed.fetch_add(1, Ordering::SeqCst);
                done(Ok(Vec::new()));
            });
            let mut picture = Pixmap::new(64, 64).unwrap();
            let drawn = crate::draw::draw(&mut picture, &spec, 1.0, &crate::draw::tests::world_frame(), true);
            assert!(drawn.error.as_deref().is_some_and(|e| e.contains("local network")), "{:?}", drawn.error);
            assert_eq!(sent.load(Ordering::SeqCst), 0, "the redirected document must send no local tiles");
            clear_fetcher();
        }
        // Resolved forbidden IPs never reach even the fixture connector. A regression can
        // only contact this test's own listener, not a real metadata or local service.
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        for ip in ["169.254.169.254:80", "0.0.0.0:80", "[fe80::1]:80", "[::]:80"] {
            let agent = native::fixture_agent(ip.parse().unwrap(), target.local_addr().unwrap(), false);
            assert!(native::get(&agent, "http://blocked.example/", &[]).unwrap_err().contains("resolves to"));
        }
        assert_eq!(target.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    /// Draws the actual raster selection path against seeded cache entries, without I/O.
    fn draw_cached_raster(url: &str, from: crate::address::Origin) -> (Pixmap, crate::Drawn) {
        let mut style = crate::style::Style::parse(&serde_json::json!({"version":8,
            "sources":{"s":{"type":"raster","tiles":[url],"maxzoom":0}},
            "layers":[{"id":"r","type":"raster","source":"s"}]}))
        .unwrap();
        if let Some((_, crate::style::Source::Raster { from: origin, .. })) = style.sources.first_mut() {
            *origin = Some(from.clone());
        }
        let resolved = crate::source::Resolved {
            retry: false,
            style,
            from: Some(from),
            sprites: Vec::new(),
            attribution: Vec::new(),
            left_out: Vec::new(),
            made: Mutex::new(Instant::now()),
            waiting: false,
        };
        let frame = crate::draw::tests::world_frame();
        let mut image = Pixmap::new(64, 64).unwrap();
        let mut drawn = crate::Drawn::default();
        crate::draw::draw_layers(Some(&mut image), (64, 64), &frame.extent(64, 64), &resolved, &frame, crate::draw::Pass::All, &mut drawn);
        (image, drawn)
    }

    /// Browser-normalized metadata reaches the document consumer atomically with its bytes.
    /// Descendants carry Public through the real tile queue to the replacement transport,
    /// which refuses a normalized local address before its simulated send.
    #[test]
    fn replacement_transport_destinations_keep_normalized_origins_and_ceiling() {
        let _turn = turn();
        let sent = Arc::new(Mutex::new(Vec::new()));
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let attempted = attempts.clone();
        let observed = sent.clone();
        set_fetcher_with_origin(move |url, ceiling, done, _| {
            attempted.lock().unwrap().push((url.clone(), ceiling));
            let normalized = if url == "https://public.example\\@localhost/style.json" {
                "https://public.example/@localhost/style.json"
            } else if url == "http://local%68ost/tile.png" {
                "http://127.0.0.1/tile.png"
            } else {
                &url
            };
            let check = crate::address::check_reach(normalized, ceiling);
            done(check.map(|_| {
                observed.lock().unwrap().push((normalized.to_string(), ceiling));
                Fetched { validators: Default::default(), bytes: b"{}".to_vec(), origin: crate::address::Origin::named(normalized) }
            }));
        });
        let root = "https://public.example\\@localhost/style.json";
        document(root, None);
        wait(std::time::Duration::from_secs(2));
        let (state, origin) = document(root, None);
        assert!(matches!(state, State::Ready(_)));
        let origin = origin.unwrap();
        assert_eq!(origin.url, "https://public.example/@localhost/style.json");
        assert_eq!(origin.reach, crate::address::Reach::Public);
        let child = "http://local%68ost/tile.png";
        get_tile_from(child, Want::Image, Some(&origin));
        wait(std::time::Duration::from_secs(2));
        assert!(matches!(get_tile_from(child, Want::Image, Some(&origin)), State::Failed(_)));
        assert_eq!(attempts.lock().unwrap().last().unwrap(), &(child.to_string(), crate::address::Reach::Public));
        assert_eq!(attempts.lock().unwrap().len(), 2, "the child reaches the normalization boundary");
        assert_eq!(sent.lock().unwrap().len(), 1, "normalized local child never reaches send");
        assert!(origin.check("http://127.0.0.1/tile.png").is_err());
    }

    /// The replacement transport, which sees every redirect, owns the retained binding.
    /// Returning anonymously to the original server must not restore a dropped login.
    #[test]
    fn replacement_destinations_do_not_restore_dropped_logins() {
        let _turn = turn();
        let plain = "https://redirect-binding.example/style.json";
        let binding = crate::logins::activate(
            "https://redirect-binding.example",
            "redirect-fixture",
            crate::logins::Method::Header("X-Key".into()),
            "fixture",
            false,
        )
        .unwrap();
        let bound = crate::logins::bind(&binding, plain).unwrap();
        for retained in [false, true] {
            let origin = crate::address::Origin::named(plain);
            let origin = if retained { origin.retain_binding(&bound).unwrap() } else { origin };
            set_fetcher_with_origin(move |_, _, done, _| {
                done(Ok(Fetched { validators: Default::default(), bytes: Vec::new(), origin: origin.clone() }));
            });
            let (tx, rx) = std::sync::mpsc::channel();
            fetch_reached(bound.clone(), crate::address::Reach::Local, Box::new(move |r| tx.send(r).unwrap()), &[]);
            let fetched = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap().unwrap();
            let child = crate::template::join(&fetched.origin.url, "tile.json");
            assert_eq!(rustgis_data::login_address::parse(&child).unwrap().is_some(), retained);
        }
        crate::logins::deactivate(&binding);
    }

    /// Local bytes and local failures cannot prevent a public-ceiling fetch of the same name.
    #[test]
    fn cached_destinations_refetch_under_the_requested_reach() {
        use crate::address::{Origin, Reach};
        let _turn = turn();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sent = calls.clone();
        set_fetcher_with_origin(move |_, ceiling, done, _| {
            sent.lock().unwrap().push(ceiling);
            done(Err("fixture destination refused".into()));
        });
        let from = Origin::named("https://public-document.example/style.json");
        for ready in [true, false] {
            let url = format!("https://split-cache.example/{ready}");
            let entry = if ready {
                Entry::Ready(Arc::new(Payload::Empty), 64, Some(Origin { url: url.clone(), reach: Reach::Local }))
            } else {
                Entry::Failed("http status: 404".into(), Instant::now())
            };
            store(&url, entry);
            assert!(matches!(get_tile_from(&url, Want::Image, Some(&from)), State::Pending), "a restricted fetch must start");
            wait(std::time::Duration::from_secs(2));
            assert!(matches!(get_tile_from(&url, Want::Image, Some(&from)), State::Failed(e) if e == "fixture destination refused"));
        }
        assert_eq!(*calls.lock().unwrap(), [Reach::Public, Reach::Public]);
        let url = "https://split-cache.example/reverse";
        store_from(url, Entry::Failed("restricted refusal".into(), Instant::now()), Reach::Public);
        assert!(matches!(get_tile(url, Want::Image), State::Pending), "explicit requests retry restrictive failures too");
        wait(std::time::Duration::from_secs(2));
        assert_eq!(calls.lock().unwrap().last(), Some(&Reach::Local));
        let url = "https://split-cache.example/reusable";
        store(url, Entry::Ready(Arc::new(Payload::Empty), 0, Some(Origin::named(url))));
        assert!(matches!(get_tile_from(url, Want::Image, Some(&from)), State::Ready(_)));
        assert_eq!(calls.lock().unwrap().len(), 3, "a permitted ready answer is reused");
    }

    /// Concurrent layers with different reach must not evict each other's ready answer or
    /// retry failure on every frame. The transport spy never sends a network request.
    #[test]
    fn shared_destination_reaches_do_not_refetch_each_other() {
        use crate::address::{Origin, Reach};
        let _turn = turn();
        let _alarm = alarm_turn();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sent = calls.clone();
        set_fetcher_with_origin(move |url, ceiling, done, _| {
            sent.lock().unwrap().push((url.clone(), ceiling));
            done(if url.ends_with("/public") || ceiling == Reach::Local && url.ends_with("/ready") {
                let bytes: &[u8] = if ceiling == Reach::Public { br#"{"reach":"public"}"# } else { br#"{"reach":"local"}"# };
                Ok(Fetched { validators: Default::default(), bytes: bytes.to_vec(), origin: Origin { url, reach: ceiling } })
            } else if url.ends_with("/retry") {
                let seconds = if ceiling == Reach::Local { "120" } else { "30" };
                Err(crate::failure::with_retry_after("http status: 429".into(), 429, Some(seconds)))
            } else {
                Err("fixture destination refused".into())
            });
        });
        let from = Origin::named("https://public-style.example/style.json");
        for case in ["ready", "failures", "retry", "public"] {
            let url = format!("https://shared-reach.example/{case}");
            let mut retry_times = None;
            get(&url, Want::Json);
            wait(std::time::Duration::from_secs(2));
            for _ in 0..3 {
                get_from(&url, Want::Json, Some(&from));
                wait(std::time::Duration::from_secs(2));
                let local = get(&url, Want::Json);
                wait(std::time::Duration::from_secs(2));
                assert_eq!(matches!(local, State::Ready(_)), matches!(case, "ready" | "public"), "the explicit layer keeps its answer");
                let (public, origin) = document(&url, Some(&from));
                if case == "public" {
                    assert_eq!(origin.unwrap().reach, Reach::Public);
                    assert!(matches!(public, State::Ready(p) if matches!(p.as_ref(), Payload::Json(v) if v["reach"] == "public")));
                    let (local, origin) = document(&url, None);
                    assert_eq!(origin.unwrap().reach, Reach::Local);
                    assert!(matches!(local, State::Ready(p) if matches!(p.as_ref(), Payload::Json(v) if v["reach"] == "local")));
                } else {
                    let State::Failed(error) = public else { panic!("the public style must retain its refusal") };
                    if case == "retry" {
                        assert_eq!(retry_after(&error), Some(Duration::from_secs(30)));
                        let State::Failed(error) = get(&url, Want::Json) else { panic!("the explicit layer keeps its cooldown") };
                        assert_eq!(retry_after(&error), Some(Duration::from_secs(120)));
                        let c = lock();
                        let slot = c.slots.get(&url).unwrap();
                        let times = [Reach::Local, Reach::Public].map(|reach| match slot.for_reach(reach) {
                            (Entry::Failed(_, at), stored) if reach == stored => *at,
                            _ => panic!("each reach keeps its own failed-at time"),
                        });
                        if let Some(previous) = retry_times {
                            assert_eq!(times, previous, "alternating reads must not postpone either retry");
                        }
                        retry_times = Some(times);
                    }
                }
            }
            let sent = calls.lock().unwrap();
            assert_eq!(sent.iter().filter(|(u, _)| u == &url).count(), 2, "one fetch under each reach, not one per frame: {sent:?}");
            drop(sent);
            if case == "retry" {
                // Move each recorded failure just past its own original wait, without sleeping
                // or changing production clocks. The other reach's cooldown remains usable.
                for (reach, count) in [(Reach::Public, 3), (Reach::Local, 4)] {
                    let from = (reach == Reach::Public).then_some(&from);
                    let State::Failed(error) = get_from(&url, Want::Json, from) else { panic!("the cooldown is still active") };
                    let expired = Instant::now() - retry_wait(&error, RETRY) - Duration::from_secs(1);
                    store_from(&url, Entry::Failed(error, expired), reach);
                    assert!(matches!(get_from(&url, Want::Json, from), State::Pending), "retry at this reach's deadline");
                    wait(std::time::Duration::from_secs(2));
                    assert_eq!(calls.lock().unwrap().iter().filter(|(u, _)| u == &url).count(), count);
                }
            }
        }
    }

    /// A read under way at a sign-out (Earthdata, ArcGIS, Copernicus) whose answer comes after it
    /// isn't kept: the slot the sign-out's clear left pending is forgotten, and the next request
    /// reads again. A local server holds its answer until the sign-out is over.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_answer_after_a_sign_out_is_not_kept() {
        use std::io::Write;
        let _turn = turn();
        let timeout = Duration::from_secs(10);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/signed-out.json", listener.local_addr().unwrap());
        let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                read_request(&mut stream);
                if i == 0 {
                    arrived_tx.send(()).unwrap();
                    release_rx.recv_timeout(timeout).unwrap();
                }
                let body = format!("{{\"read\":{i}}}");
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        assert!(matches!(get(&url, Want::Json), State::Pending));
        arrived_rx.recv_timeout(timeout).unwrap();
        sign_out();
        assert!(matches!(lock().slots.get(&url).map(|s| &s.entry), Some(Entry::Pending)), "the clear keeps reads under way");
        release_tx.send(()).unwrap();
        wait(timeout);
        assert!(!lock().slots.contains_key(&url), "an answer asked for before the sign-out was kept");
        // Asked for again, after the sign-out: that answer is kept.
        assert!(matches!(get(&url, Want::Json), State::Pending));
        wait(timeout);
        server.join().unwrap();
        assert!(matches!(get(&url, Want::Json), State::Ready(p) if matches!(p.as_ref(), Payload::Json(v) if v["read"] == 1)));
        clear();
    }

    /// Starting, replacing or ending a signing S3 login forgets what was read before it (#5701).
    /// So does an anonymous one with its own endpoint, which says where an address is read from;
    /// one without reads what no connection reads.
    #[test]
    fn what_an_ended_s3_login_read_is_forgotten() {
        use crate::s3::{Connection, Credentials};
        let _turn = turn();
        let login = |name: &str, key: Option<&str>| Connection {
            name: name.into(),
            endpoint: None,
            region: String::new(),
            buckets: vec!["ended-login".into()],
            credentials: key.map(|key| Credentials { access_key_id: key.into(), secret_access_key: "secret".into(), session_token: None }),
        };
        let url = "s3://ended-login/read.json";
        let read = || store_from(url, Entry::Ready(Arc::new(Payload::Json(serde_json::json!({}))), 2, None), crate::address::Reach::Local);
        let (name, binding) = ("ended-login", "00000000000057a1");

        read();
        crate::s3::connect(login(name, Some("FIRSTKEY"))).unwrap();
        assert!(peek(url).is_none(), "read before the first login");
        read();
        crate::s3::connect(login(name, Some("FIRSTKEY"))).unwrap();
        assert!(peek(url).is_some(), "the same login again changes nothing");
        crate::s3::connect(login(name, Some("OTHERKEY"))).unwrap();
        assert!(peek(url).is_none(), "other keys");
        read();
        assert!(crate::s3::disconnect(name));
        assert!(peek(url).is_none(), "disconnected");

        read();
        crate::s3::connect_saved(login(name, Some("FIRSTKEY")), binding, "c1").unwrap();
        assert!(peek(url).is_none(), "read before a saved login");
        read();
        crate::s3::connect_saved(login(name, Some("OTHERKEY")), binding, "c1").unwrap();
        assert!(peek(url).is_none(), "a saved login with other keys");
        read();
        crate::s3::connect_saved(login("ended-login-renamed", Some("OTHERKEY")), binding, "c1").unwrap();
        assert!(peek(url).is_none(), "a saved login under another name");
        assert!(crate::s3::disconnect("ended-login-renamed"));

        read();
        crate::s3::connect(login(name, None)).unwrap();
        assert!(peek(url).is_some(), "an anonymous connection starting");
        assert!(crate::s3::disconnect(name));
        assert!(peek(url).is_some(), "an anonymous connection ending");

        let elsewhere = Connection { endpoint: Some("http://127.0.0.1:9".into()), ..login(name, None) };
        crate::s3::connect(elsewhere).unwrap();
        assert!(peek(url).is_none(), "an anonymous endpoint starting");
        read();
        assert!(crate::s3::disconnect(name));
        assert!(peek(url).is_none(), "an anonymous endpoint ending");
        clear();
    }

    /// A pending or dropped restricted fetch cannot blank a completed explicit layer.
    /// Forgetting a resource or clearing the cache removes both retained outcomes.
    #[test]
    fn a_restricted_read_preserves_the_explicit_answer_while_pending_or_dropped() {
        use crate::address::{Origin, Reach};
        let _turn = turn();
        let (tx, rx) = std::sync::mpsc::channel();
        set_fetcher_with_origin(move |url, ceiling, done, _| {
            if ceiling == Reach::Public {
                tx.send(done).unwrap();
            } else {
                done(Ok(Fetched { validators: Default::default(), bytes: b"{}".to_vec(), origin: Origin { url, reach: Reach::Local } }));
            }
        });
        let from = Origin::named("https://public-style.example/style.json");
        for clear_all in [false, true] {
            let url = format!("https://pending-reach.example/{clear_all}");
            get(&url, Want::Json);
            wait(std::time::Duration::from_secs(2));
            assert!(matches!(get_from(&url, Want::Json, Some(&from)), State::Pending));
            let pending = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            assert!(matches!(get(&url, Want::Json), State::Ready(_)));
            assert!(peek(&url).is_some());
            assert!(peek_from(&url, Some(&from)).is_none(), "public readers cannot see retained local bytes");
            drop(pending);
            wait(std::time::Duration::from_secs(2));
            assert!(matches!(get(&url, Want::Json), State::Ready(_)), "dropping the public fetch preserves the local layer");
            assert!(matches!(get_from(&url, Want::Json, Some(&from)), State::Pending));
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()(Err("fixture destination refused".into()));
            wait(std::time::Duration::from_secs(2));
            assert!(matches!(get_from(&url, Want::Json, Some(&from)), State::Failed(_)));
            if clear_all {
                clear();
            } else {
                forget(&url);
            }
            assert!(peek(&url).is_none(), "the retained local answer was forgotten");
            assert!(matches!(get_from(&url, Want::Json, Some(&from)), State::Pending), "the retained public failure was forgotten");
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()(Err("fixture destination refused".into()));
            wait(std::time::Duration::from_secs(2));
        }
    }

    /// The native response's effective origin keeps the selected saved S3 account for
    /// relative documents, without transferring that binding to another server.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_destination_origins_keep_saved_s3_selection() {
        let _turn = turn();
        let base = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".into()]);
        let binding = "0123456789abcdef";
        let name = "destination-origin-binding";
        crate::s3::connect_saved(
            crate::s3::Connection {
                name: name.into(),
                endpoint: Some(base.clone()),
                region: "us-east-1".into(),
                buckets: vec!["bucket".into()],
                credentials: None,
            },
            binding,
            "destination-account",
        )
        .unwrap();
        let bound = rustgis_data::s3_address::bind(binding, &base, "s3://bucket/styles/style.json").unwrap();
        let got = native::fetch_answer(&native::agent(), &bound, crate::address::Reach::Local, false, &[]).unwrap();
        let reported = crate::address::Origin::named(&crate::s3::prepare(&bound).unwrap().url).retain_binding(&bound).unwrap();
        assert_eq!(reported, got.origin, "the no-redirect replacement adapter retains the same S3 selection");
        let child = crate::template::join(&got.origin.url, "tiles.json");
        let selected = rustgis_data::s3_address::parse(&child).unwrap();
        assert!(selected.is_some(), "a relative document must retain the selected S3 binding");
        assert_eq!(selected.unwrap().binding, binding);
        assert_eq!(crate::s3::prepare(&child).unwrap().url, format!("{base}/bucket/styles/tiles.json"));
        let external = crate::template::join(&got.origin.url, "https://other-origin.example/tiles.json");
        assert!(rustgis_data::s3_address::parse(&external).unwrap().is_none());
        crate::s3::disconnect(name);
        // Joining is independent of the live login registry. A removed selection keeps the
        // child's address and fails preparation, rather than substituting the parent.
        assert_eq!(crate::template::join(&got.origin.url, "tiles.json"), child);
        assert!(crate::s3::prepare(&child).is_err());
    }

    /// A cached DNS refusal reaches the drawing, while a missing tile is said only as the server
    /// having none of the tiles in view, not as a failure of its own.
    #[test]
    fn cached_destination_failures_reach_raster_drawing() {
        let _turn = turn();
        let from = crate::address::Origin::named("https://public-document.example/style.json");
        set_fetcher_with_origin(|_, _, done, _| done(Err("fixture resolves to the local network".into())));
        for (case, reach) in
            [("local", crate::address::Reach::Local), ("public", crate::address::Reach::Public), ("missing", crate::address::Reach::Public)]
        {
            let url = format!("http://cached-draw.example/{case}");
            let entry = if case == "missing" {
                Entry::Failed("http status: 404".into(), Instant::now())
            } else {
                let mut image = Pixmap::new(1, 1).unwrap();
                image.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
                Entry::Ready(Arc::new(Payload::Image(image)), 4, Some(crate::address::Origin { url: url.clone(), reach }))
            };
            let ceiling = if case == "local" { crate::address::Reach::Local } else { crate::address::Reach::Public };
            store_from(&url, entry, ceiling);
            draw_cached_raster(&url, from.clone());
            wait(std::time::Duration::from_secs(2));
            let (image, drawn) = draw_cached_raster(&url, from.clone());
            let missing = crate::draw::none_on_the_server(404);
            assert_eq!(drawn.error.is_some(), case == "local", "{case}: {:?}", drawn.error);
            assert_eq!(drawn.absent, (case == "missing").then_some(missing), "{case}");
            assert_eq!(image.pixel(32, 32).unwrap().alpha() > 0, case == "public");
        }
    }

    /// Partial WMTS composites retain both their useful pixels and the refused-component
    /// warning, including the short-lived composite cache hit.
    #[test]
    fn partial_warp_destinations_report_refused_components() {
        use rustgis_data::ogc::warp::{Grid, Matrix, Warp};
        let _turn = turn();
        set_fetcher_with_origin(|_, _, done, _| done(Err("fixture resolves to the local network".into())));
        let warp = Warp {
            epsg: 4326,
            grid: Grid::Tiles(vec![Matrix {
                id: "m".into(),
                left: -180.0,
                top: 90.0,
                cell: 180.0 / 256.0,
                tile_w: 256,
                tile_h: 256,
                cols: 2,
                rows: 1,
            }]),
            area: None,
            systems: Vec::new(),
        };
        let template = warp.address("http://partial-warp.example/{nm}/{ncol}/{nrow}");
        let url = crate::template::expand(&template, crate::template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
        let (base, _, spec) = Warp::parse(&url).unwrap();
        let half = crate::template::HALF_WORLD;
        let plan = spec.plan(base, [-half, -half, half, half], 256, &crate::warp::transformer(4326).unwrap());
        assert_eq!(plan.parts.len(), 2);
        for (i, part) in plan.parts.iter().enumerate() {
            let mut image = Pixmap::new(1, 1).unwrap();
            image.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
            let reach = if i == 0 { crate::address::Reach::Public } else { crate::address::Reach::Local };
            store(
                &part.url,
                Entry::Ready(Arc::new(Payload::Image(image)), 4, Some(crate::address::Origin { url: part.url.clone(), reach })),
            );
        }
        let from = crate::address::Origin::named("https://public-document.example/style.json");
        draw_cached_raster(&url, from.clone());
        wait(std::time::Duration::from_secs(2));
        for _ in 0..2 {
            let (image, drawn) = draw_cached_raster(&url, from.clone());
            assert!(image.pixels().iter().any(|p| p.alpha() > 0), "valid component still draws");
            assert!(drawn.error.as_deref().is_some_and(|e| e.contains("local network")), "{:?}", drawn.error);
        }
    }

    /// A public style's WMS composite must not regain a local allowance for its parts or
    /// reuse a composite made explicitly from local answers. Cache seeding performs no I/O.
    #[test]
    fn warped_destinations_keep_the_document_boundary() {
        let _turn = turn();
        let url = "http://warped-local-destination.example/wms#rustgis-warp=0/0/0;crs=4326;map=east";
        let (base, (z, x, y), warp) = rustgis_data::ogc::warp::Warp::parse(url).unwrap();
        let extent = crate::template::TileId { z, x, y }.extent();
        let transformer = crate::warp::transformer(warp.epsg).unwrap();
        let plan = warp.plan(base, [extent.min_x, extent.min_y, extent.max_x, extent.max_y], 256, &transformer);
        assert!(!plan.parts.is_empty(), "the fixture must require source pictures");
        for part in plan.parts {
            let origin = crate::address::Origin { url: part.url.clone(), reach: crate::address::Reach::Local };
            store(&part.url, Entry::Ready(Arc::new(Payload::Image(Pixmap::new(1, 1).unwrap())), 4, Some(origin)));
        }
        let from = crate::address::Origin::named("https://public-document.example/style.json");
        set_fetcher_with_origin(|_, ceiling, done, _| {
            assert_eq!(ceiling, crate::address::Reach::Public);
            done(Err("fixture resolves to the local network".into()));
        });
        assert!(matches!(get_tile(url, Want::Image), State::Ready(_)), "explicit local composition still works");
        assert!(matches!(get_tile_from(url, Want::Image, Some(&from)), State::Pending), "a cached local composite needs restricted parts");
        wait(std::time::Duration::from_secs(2));
        assert!(
            matches!(get_tile_from(url, Want::Image, Some(&from)), State::Failed(e) if e.contains("local network")),
            "composition must inherit public reach and report its failed restricted fetch"
        );
    }

    /// Replaces only the fixture's public DNS names; all connections, if a check regresses,
    /// can reach only the listener this test just created.
    #[cfg(not(target_arch = "wasm32"))]
    #[derive(Debug)]
    pub(super) struct LocalAnswer(pub(super) std::net::SocketAddr);

    #[cfg(not(target_arch = "wasm32"))]
    impl ureq::unversioned::resolver::Resolver for LocalAnswer {
        fn resolve(
            &self,
            uri: &ureq::http::Uri,
            config: &ureq::config::Config,
            timeout: ureq::unversioned::transport::NextTimeout,
        ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
            if uri.host().is_some_and(|host| host.ends_with(".example")) {
                let mut answer = self.empty();
                answer.push(self.0);
                Ok(answer)
            } else {
                ureq::unversioned::resolver::DefaultResolver::default().resolve(uri, config, timeout)
            }
        }
    }

    /// GET, HEAD and downloads use the same checked resolver and recheck redirected names.
    /// A refusal must occur before connecting, not after a response or timeout.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn native_destinations_filter_dns_before_connecting() {
        let _turn = turn();
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let answer = target.local_addr().unwrap();
        let public = format!("http://destinations.example:{}/tile", answer.port());
        for config in [native::agent().config().clone(), native::download_agent(std::time::Duration::from_secs(1)).config().clone()] {
            assert!(config.proxy().is_none(), "a proxy must not bypass checked DNS");
            let agent = native::checked_agent(config, LocalAnswer(answer), true);
            assert!(native::get(&agent, &public, &[]).unwrap_err().contains("resolves to"));
            assert!(native::head_with(&agent, &public).unwrap_err().contains("resolves to"));
        }
        assert_eq!(target.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "no forbidden connection was attempted");

        let split = serve(vec!["HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".into()]);
        let listener: std::net::SocketAddr = split.strip_prefix("http://").unwrap().parse().unwrap();
        let explicit = format!("http://self-hosted.example:{}/tiles", listener.port());
        let agent = native::checked_agent(native::agent().config().clone(), LocalAnswer(listener), false);
        let fetched = native::fetch_answer(&agent, &explicit, crate::address::Reach::Local, false, &[]).unwrap();
        assert_eq!(fetched.bytes, b"tile");
        assert_eq!(fetched.origin.url, explicit, "preserve the hostname used for TLS and relative references");
        assert_eq!(fetched.origin.reach, crate::address::Reach::Local);

        // Explicit local services still work, including a checked same-origin redirect.
        let local = serve(vec![
            "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".into(),
        ]);
        assert_eq!(download_blocking_limited(&local, 4).unwrap(), b"tile");
    }

    /// An agent that fetches `https://` addresses over plain TCP, as if TLS were there, so a test
    /// server on this computer can stand for an HTTPS server.
    #[cfg(not(target_arch = "wasm32"))]
    fn plain_tls_agent() -> ureq::Agent {
        use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, TcpConnector, Transport};
        #[derive(Debug)]
        struct ClaimsTls;
        #[derive(Debug)]
        struct Claimed<T>(T);
        impl<In: Transport> Connector<In> for ClaimsTls {
            type Out = Box<dyn Transport>;
            fn connect(&self, _: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, ureq::Error> {
                Ok(chained.map(|transport| Claimed(transport).boxed()))
            }
        }
        impl<T: Transport> Transport for Claimed<T> {
            fn buffers(&mut self) -> &mut dyn Buffers {
                self.0.buffers()
            }
            fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
                self.0.transmit_output(amount, timeout)
            }
            fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
                self.0.await_input(timeout)
            }
            fn is_open(&mut self) -> bool {
                self.0.is_open()
            }
            fn is_tls(&self) -> bool {
                true
            }
        }
        native::fixture_transport_agent(TcpConnector::default().chain(ClaimsTls))
    }

    /// Never from HTTPS down to plain HTTP, however the scheme is written: the HTTP client reads
    /// `HTTPS://` as `https://`, so the check must too, for GET and HEAD alike.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_redirect_never_goes_from_https_to_http_in_any_case() {
        let _turn = turn();
        let redirect = |to: &str| format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile".to_string();
        let agent = plain_tls_agent();
        for (from, to) in [("HTTPS", "http"), ("https", "HTTP"), ("HttpS", "Http"), ("https", "http")] {
            // Where the redirect leads, recording whether anything was asked of it.
            let (plain, asked) = serve_recorded(vec![ok.clone().into_bytes(), ok.clone().into_bytes()]);
            let plain = plain.replacen("http", to, 1);
            for head in [false, true] {
                let secure = serve(vec![redirect(&format!("{plain}/leak"))]).replacen("http", from, 1);
                let url = format!("{secure}/x");
                let err = if head { native::head_with(&agent, &url).map(|_| ()) } else { native::get(&agent, &url, &[]).map(|_| ()) }
                    .unwrap_err();
                assert!(err.contains("a redirect from https to http"), "{from} → {to}, head {head}: {err}");
            }
            assert!(asked.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "{from} → {to}: the http server was asked");
        }
        // HTTPS to HTTPS, in whatever case, is followed.
        for (from, to) in [("HTTPS", "https"), ("https", "HTTPS"), ("https", "https")] {
            let next = serve(vec![ok.clone()]).replacen("http", to, 1);
            let base = serve(vec![redirect(&format!("{next}/tile.png"))]).replacen("http", from, 1);
            assert_eq!(native::get(&agent, &format!("{base}/old.png"), &[]).unwrap(), b"tile", "{from} → {to}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fetches_are_limited_per_server() {
        assert_eq!(native::host("https://Tile.Example.org/1/2/3.png"), "tile.example.org");
        assert_eq!(native::host("http://127.0.0.1:8080/a?b#c"), "127.0.0.1:8080");
        assert_eq!(native::host("https://user:pw@example.org"), "example.org");
        assert_eq!(native::host(&format!("{DOWNLOAD}https://example.org/x")), "example.org");
        let origin = "https://tile.openstreetmap.org";
        let tile = format!("{origin}/0/0/0.png");
        let bound = rustgis_data::login_address::bind("0123456789abcdef", origin, &tile).unwrap();
        assert_eq!(native::host(&format!("{TILE_SAMPLE}{bound}")), "tile.openstreetmap.org");
        assert_eq!(native::host("https://example.org/a.pmtiles#rustgis-range=0-9"), "example.org");
        assert_eq!(native::host("mbtiles:/data/a.mbtiles/1/2/3"), "");
        assert_eq!(native::host("not an address"), "");
        // OpenStreetMap's servers get fewer than other servers; local reads aren't limited.
        assert!(native::cap("tile.openstreetmap.org") < native::cap("example.org"));
        assert_eq!(native::cap("a.tile.openstreetmap.org"), native::cap("tile.openstreetmap.org"));
        assert!(native::cap("") >= native::cap("example.org"));
        // One rule for servers, shared with the browser's scheduler; local reads take every worker.
        for host in ["tile.openstreetmap.org", "b.tile.openstreetmap.org:443", "download.dataspace.copernicus.eu", "example.org"] {
            assert_eq!(native::cap(host), crate::schedule::cap(host), "{host}");
        }
        assert_eq!(native::cap(""), native::WORKERS);
        // Copernicus Data Space's data servers get an account's quota; its catalog has none.
        for host in ["download", "zipper", "eodata"] {
            assert_eq!(native::cap(&format!("{host}.dataspace.copernicus.eu:443")), 4);
        }
        assert_eq!(native::cap("stac.dataspace.copernicus.eu"), native::cap("example.org"));
        assert_eq!(native::cap("download.dataspace.copernicus.eu.example.org"), native::cap("example.org"));
        // An absolute name (a trailing dot) is its server, as the token is sent to it (#2886).
        let absolute = "https://Download.Dataspace.Copernicus.eu./a.tif";
        assert!(crate::copernicus::is_data_host(absolute));
        assert_eq!(native::host(absolute), "download.dataspace.copernicus.eu");
        assert_eq!(native::host("http://example.org.:8080/a"), "example.org:8080");
        // The newest job whose server has room.
        let full = native::cap("a.org");
        let active: HashMap<String, usize> = [("a.org".to_string(), full)].into();
        assert_eq!(native::pick(&["b.org", "a.org", "b.org", "a.org"], &active), Some(2));
        assert_eq!(native::pick(&["a.org", "a.org"], &active), None);
        assert_eq!(native::pick(&["a.org"], &HashMap::new()), Some(0));
    }

    /// A server that drops its first `drops` connections once their request is in and `cut` is
    /// sent, then answers with `answer`, and how many requests it has had.
    #[cfg(not(target_arch = "wasm32"))]
    fn serve_after_drops(drops: usize, cut: &'static str, answer: &'static str) -> (String, Arc<AtomicUsize>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let _ = read_request(&mut stream);
                let sent = if n.fetch_add(1, Ordering::SeqCst) < drops { cut } else { answer };
                let _ = stream.write_all(sent.as_bytes());
            }
        });
        (base, asked)
    }

    /// A range whose connection drops before its answer, or before its whole body, is asked for
    /// again (#2886); a refusal, a connection refused and a request for a whole address aren't.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_range_whose_connection_drops_is_asked_for_again() {
        const PART: &str =
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\nrust";
        let agent = native::agent();
        // The start of `PART`, two of its four bytes in.
        const CUT: &str = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\nru";
        for cut in ["", CUT] {
            let (base, asked) = serve_after_drops(2, cut, PART);
            assert_eq!(native::get(&agent, &format!("{base}/a{RANGE}0-3"), &[]).unwrap(), b"rust");
            assert_eq!(asked.load(Ordering::SeqCst), 3);
            let (base, asked) = serve_after_drops(1, cut, PART);
            assert_eq!(native::get(&agent, &format!("{base}/a{TAIL}4"), &[]).unwrap(), b"rust");
            assert_eq!(asked.load(Ordering::SeqCst), 2);
        }

        let (base, asked) = serve_after_drops(1, "", "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        let e = native::get(&agent, &format!("{base}/a"), &[]).unwrap_err();
        assert!(!connection_dropped(&e), "{e}");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let (base, asked) = serve_after_drops(0, "", "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        assert_eq!(native::get(&agent, &format!("{base}/a{RANGE}0-3"), &[]).unwrap_err(), "http status: 503");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let e = native::get(&agent, &format!("http://{closed}/a{RANGE}0-3"), &[]).unwrap_err();
        assert!(!connection_dropped(&e), "{e}");
    }

    /// A range dropped every time fails after its tries, saying so; one no longer wanted stops
    /// waiting for its next try.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_range_always_dropped_fails_after_its_tries() {
        let agent = native::agent();
        let (base, asked) = serve_after_drops(usize::MAX, "", "");
        let url = format!("{base}/a{RANGE}0-3");
        let e = native::get_detailed(&agent, &url).unwrap_err();
        assert!(e.message.ends_with(" (the connection dropped, tries: 5)") && connection_dropped(&e.message), "{}", e.message);
        assert_eq!(e.reason, crate::failure::Reason::Unreachable);
        assert_eq!(asked.load(Ordering::SeqCst), 5);

        let (base, asked) = serve_after_drops(usize::MAX, "", "");
        let seen = asked.clone();
        let still: Still = Arc::new(move || seen.load(Ordering::SeqCst) < 2);
        let e = with_still(still, || native::get(&agent, &format!("{base}/a{RANGE}0-3"), &[])).unwrap_err();
        assert!(!connection_dropped(&e), "{e}");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// A read's failure at its overall time limit is known by its fetcher's record, not by its
    /// words (#3883): one whose words a login's redaction changed is still known, and other text
    /// with the same words isn't taken for one. Recorded, it is never kept for a cooldown when a
    /// time-limited read gave it.
    #[test]
    fn a_failure_past_a_read_limit_is_known_by_its_record() {
        let limit = past_read_limit(SUMMARY_READ_LIMIT);
        // As redaction of a password "full" would leave it.
        let redacted = format!("https://limit-record.example/a.tif: {}", limit.replace("full", "[redacted]"));
        let other = format!("https://limit-record.example/b.tif: {limit}");
        assert!(!is_past_read_limit(&redacted) && !is_past_read_limit(&other));
        note_past_read_limit(&redacted);
        assert!(is_past_read_limit(&redacted) && is_past_read_limit(&format!("summary: {redacted}")));
        assert!(!is_past_read_limit(&other), "known by its words");
        let limited = rustgis_data::source::remote::time_limited_still(Arc::new(|| true));
        assert!(!keep_failure(&redacted, &Some(limited.clone())));
        assert!(keep_failure(&other, &Some(limited)) && keep_failure(&redacted, &None));
        for n in 0..PAST_LIMIT_KEPT {
            note_past_read_limit(&format!("https://limit-record.example/{n}.tif: {limit}"));
        }
        assert!(!is_past_read_limit(&redacted), "the oldest is let go");
    }

    #[test]
    fn only_a_dropped_connection_is_read_back_as_one() {
        assert!(connection_dropped("https://example.org/a.tif: io: Peer disconnected (the connection dropped, tries: 5)"));
        for e in ["io: Peer disconnected", "http status: 503 (retry after 30 s)", "x (the connection dropped, tries: many)", ""] {
            assert!(!connection_dropped(e), "{e}");
        }
    }

    /// Many tiles from one server are fetched more than 8 at a time (the old pool), and never
    /// more than the server's cap.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn fetches_from_one_server_run_side_by_side() {
        use std::io::{Read, Write};
        use std::sync::mpsc;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let open = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let (o, m) = (open.clone(), most.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (o, m) = (o.clone(), m.clone());
                std::thread::spawn(move || {
                    let now = o.fetch_add(1, Ordering::SeqCst) + 1;
                    m.fetch_max(now, Ordering::SeqCst);
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    std::thread::sleep(std::time::Duration::from_millis(150)); // test-wait: keep fixture requests overlapping to measure concurrency
                    o.fetch_sub(1, Ordering::SeqCst);
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntile");
                });
            }
        });
        let (tx, rx) = mpsc::channel();
        let n = 40;
        for i in 0..n {
            let tx = tx.clone();
            native::fetch(format!("http://{addr}/{i}.png"), Box::new(move |r| drop(tx.send(r))), &[]);
        }
        for _ in 0..n {
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap(), b"tile");
        }
        let most = most.load(Ordering::SeqCst);
        assert!(most > 8, "only {most} at a time");
        assert!(most <= native::cap(&addr.to_string()), "{most} at a time");
    }

    /// Successful bytes and browser decodes cannot populate a shared cache after their owner
    /// retires, including a decode held across reload; active owners still populate it.
    #[test]
    fn retired_successes_do_not_populate_the_tile_cache() {
        let _turn = turn();
        let held = Arc::new(Mutex::new(Vec::<Done>::new()));
        let hold = held.clone();
        set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let decoded = Arc::new(Mutex::new(Vec::<(Vec<u8>, Decoded)>::new()));
        let hold = decoded.clone();
        let old = image_decoder().lock().unwrap().clone();
        struct RestoreDecoder(Option<Arc<ImageDecoder>>);
        impl Drop for RestoreDecoder {
            fn drop(&mut self) {
                *image_decoder().lock().unwrap() = self.0.take();
            }
        }
        let _restore = RestoreDecoder(old);
        set_image_decoder(move |bytes, done| hold.lock().unwrap().push((bytes, done)));
        let png = Pixmap::new(1, 1).unwrap().encode_png().unwrap();
        let mut failures = Vec::new();
        for want in [Want::Image, Want::Json, Want::Vector] {
            for revoke in [false, true] {
                let url = format!("https://retired-success.invalid/{want:?}-{revoke}");
                let live = Arc::new(std::sync::atomic::AtomicBool::new(true));
                let flag = live.clone();
                assert!(matches!(with_still(Arc::new(move || flag.load(Ordering::SeqCst)), || get(&url, want)), State::Pending));
                let done = held.lock().unwrap().pop().unwrap();
                if want == Want::Image {
                    done(Ok(png.clone()));
                    assert_eq!(decoded.lock().unwrap().len(), 1, "real cache entry waits for browser decoding");
                    clear();
                    live.store(!revoke, Ordering::SeqCst);
                    let (bytes, done) = decoded.lock().unwrap().pop().unwrap();
                    done(Err(bytes));
                } else {
                    live.store(!revoke, Ordering::SeqCst);
                    done(Ok(if want == Want::Json { b"1".to_vec() } else { Vec::new() }));
                }
                if peek(&url).is_some() == revoke {
                    failures.push(format!("{want:?}: cached success with revoke={revoke}"));
                    if revoke {
                        forget(&url);
                    }
                }
                if revoke {
                    assert!(matches!(get(&url, want), State::Pending));
                    // A fresh live caller can finish immediately, with no inherited failure.
                    let done = held.lock().unwrap().pop().unwrap();
                    done(Ok(Vec::new()));
                    assert!(matches!(get(&url, want), State::Ready(_)));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// Revocation belongs to the caller, while a genuine server failure belongs to the resource.
    /// Header caches must let a later caller retry immediately under its own lifetime.
    #[test]
    fn revoked_archive_headers_do_not_delay_live_callers() {
        let _turn = crate::cache::turn();
        let _alarm = crate::cache::alarm_turn();
        let held = Arc::new(Mutex::new(Vec::<Done>::new()));
        let hold = held.clone();
        set_fetcher(move |_, done| hold.lock().unwrap().push(done));
        let mut failures = Vec::new();
        for cog in [false, true] {
            let url = if cog { "https://revoked-header.invalid/retry.tif" } else { "https://revoked-header.invalid/retry.pmtiles" };
            let ask = || if cog { crate::cog::info(url).map(|i| i.is_some()) } else { crate::pmtiles::info(url).map(|i| i.is_some()) };
            let live = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let flag = live.clone();
            let still: Still = Arc::new(move || flag.load(Ordering::SeqCst));
            assert_eq!(with_still(still, ask), Ok(false));
            // A distinct live tile joins the scoped header read. Its resource must not keep
            // the loader's cancellation, even though its own initiating lifetime is current.
            let tile = format!("{}:0/0/0@{url}", if cog { "cog" } else { "pmtiles" });
            assert!(matches!(get(&tile, Want::Image), State::Pending));
            live.store(false, Ordering::SeqCst);
            held.lock().unwrap().pop().unwrap()(Err("HTTP 503".into()));
            if lock().slots.contains_key(&tile) {
                failures.push(format!("{tile}: a joining live tile cached the retired loader's failure"));
            }
            let retry = ask();
            let tile_retry = get(&tile, Want::Image);
            if !matches!(tile_retry, State::Pending) {
                failures.push(format!("{tile}: the next live draw could not retry immediately"));
            }
            let next = held.lock().unwrap().pop();
            if retry != Ok(false) || next.is_none() {
                failures.push(format!("{url}: a revoked owner's error delayed a live caller: {retry:?}"));
            }
            if let Some(done) = next {
                done(Err("HTTP 503".into()));
                assert!(ask().is_err(), "a live owner's server failure keeps its retry delay");
                assert!(matches!(get(&tile, Want::Image), State::Failed(_)), "live tile failures still keep the server's retry delay");
                assert!(held.lock().unwrap().is_empty());
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// A shared tile slot and its server queue retain their owners, release retired reads,
    /// and let live callers retry without inheriting another request's cancellation.
    #[test]
    fn fetches_through_the_fetcher_once() {
        #[cfg(not(target_arch = "wasm32"))]
        if isolate_cache_fixture("cache::tests::fetches_through_the_fetcher_once") {
            return;
        }
        use std::sync::mpsc;
        let _turn = crate::cache::turn();

        fn receive(rx: &mpsc::Receiver<()>) {
            rx.recv_timeout(Duration::from_secs(10)).expect("the test fetcher answered or admitted the request");
        }

        let (completed_tx, completed_rx) = mpsc::channel();
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        set_fetcher(move |url, done| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            if url.ends_with("ok.json") {
                done(Ok(b"[1, 2]".to_vec()))
            } else {
                done(Err("404".into()))
            }
            completed_tx.send(()).unwrap();
        });
        let g = generation();
        assert!(matches!(get("test://cache/ok.json", Want::Json), State::Pending));
        let t = Instant::now();
        while generation() <= g && t.elapsed() < Duration::from_secs(5) {
            wait_for_news(g, Duration::from_secs(5));
        }
        assert!(generation() > g);
        receive(&completed_rx);
        assert!(matches!(get("test://cache/ok.json", Want::Json), State::Ready(_)));
        assert!(peek("test://cache/ok.json").is_some());
        assert!(matches!(get("test://cache/missing.json", Want::Json), State::Pending));
        receive(&completed_rx);
        assert!(matches!(get("test://cache/missing.json", Want::Json), State::Failed(_)));
        assert!(peek("test://cache/never.json").is_none());
        // A request the fetcher dropped is forgotten, not failed: asked for again, it is fetched.
        let (completed_tx, completed_rx) = mpsc::channel();
        set_fetcher(move |url, done| {
            CALLS.fetch_add(1, Ordering::Relaxed);
            if url.ends_with("first.json") {
                done(Err(DROPPED.into()))
            } else {
                done(Ok(b"1".to_vec()))
            }
            completed_tx.send(()).unwrap();
        });
        assert!(matches!(get("test://cache/first.json", Want::Json), State::Pending));
        receive(&completed_rx);
        assert!(matches!(get("test://cache/first.json", Want::Json), State::Pending), "fetched again");
        receive(&completed_rx);
        assert_eq!(CALLS.load(Ordering::Relaxed), 4);

        // A server has a few fetches under way at once; the newest waiting tile goes next (#635).
        static HELD: Mutex<Vec<(String, Done)>> = Mutex::new(Vec::new());
        let (started_tx, started_rx) = mpsc::channel();
        set_fetcher(move |url, done| {
            if url.starts_with("test://held/") {
                HELD.lock().unwrap().push((url, done));
                started_tx.send(()).unwrap();
            } else {
                done(Ok(b"1".to_vec()));
            }
        });
        let n = crate::schedule::PER_HOST + 3;
        for i in 0..n {
            assert!(matches!(get(&format!("test://held/{i}.json"), Want::Json), State::Pending));
        }
        for _ in 0..crate::schedule::PER_HOST {
            receive(&started_rx);
        }
        assert_eq!(HELD.lock().unwrap().len(), crate::schedule::PER_HOST);
        let (completed_url, done) = HELD.lock().unwrap().remove(0);
        done(Ok(b"2".to_vec()));
        receive(&started_rx);
        let held: Vec<String> = HELD.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
        assert_eq!(held.len(), crate::schedule::PER_HOST);
        assert_eq!(held.last().map(String::as_str), Some(format!("test://held/{}.json", n - 1).as_str()));
        assert!(matches!(get(&completed_url, Want::Json), State::Ready(_)));
        // The rest finish, and so do the waiting ones they make room for.
        for _ in 1..n {
            let (_, done) = loop {
                if let Some(job) = HELD.lock().unwrap().pop() {
                    break job;
                }
                receive(&started_rx);
            };
            done(Ok(b"3".to_vec()));
        }
        for i in 0..n {
            assert!(matches!(get(&format!("test://held/{i}.json"), Want::Json), State::Ready(_)), "{i}");
        }

        // Waiting at the server cap must retain the initiating request's revocation and
        // diagnostics owner, even when another owner's completion starts the fetch.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let fetched = seen.clone();
        set_fetcher(move |url, done| {
            if url.starts_with("test://held/") {
                fetched.lock().unwrap().push(url.clone());
                if url == "test://held/context/diagnostics.json" {
                    let mut diagnostics = RequestDiagnostics::new(&url, "GET");
                    diagnostics.answered(503);
                    diagnostics.failed(&Failure::new(&url, "http status: 503"));
                    done(Err("http status: 503".into()));
                } else {
                    HELD.lock().unwrap().push((url, done));
                }
            } else {
                done(Ok(b"1".to_vec()));
            }
        });
        let drain_held = || loop {
            let Some((_, done)) = HELD.lock().unwrap().pop() else { break };
            done(Ok(b"3".to_vec()));
        };
        let owner = rustgis_data::diagnostics::History::default();
        let launcher = rustgis_data::diagnostics::History::default();
        let live = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag = live.clone();
        let still: Still = Arc::new(move || flag.load(Ordering::SeqCst));
        for i in 0..crate::schedule::PER_HOST {
            let _ = get(&format!("test://held/context/filler-{i}.json"), Want::Json);
        }
        let revoked = "test://held/context/revoked.json";
        let diagnostic = "test://held/context/diagnostics.json";
        let healthy = "test://held/context/healthy.json";
        let admitted = {
            let _scope = owner.enter();
            [with_still(still, || get(revoked, Want::Json)), get(diagnostic, Want::Json)]
        };
        let control = get(healthy, Want::Json);
        let held_before = HELD.lock().unwrap().len();
        live.store(false, Ordering::SeqCst);
        {
            let _scope = launcher.enter();
            drain_held();
        }
        // Drain before asserting: the RED result must not strand the other queued requests.
        assert_eq!(held_before, crate::schedule::PER_HOST);
        assert!(admitted.iter().all(|state| matches!(state, State::Pending)) && matches!(control, State::Pending));
        assert!(!seen.lock().unwrap().iter().any(|url| url == revoked), "a revoked waiting request reached the fetcher");
        assert!(!lock().slots.contains_key(revoked), "a revoked owner must not leave a shared tile failure");
        assert!(matches!(get(revoked, Want::Json), State::Pending), "a live caller starts its own fetch immediately");
        drain_held();
        assert!(matches!(get(revoked, Want::Json), State::Ready(_)));
        assert!(peek(healthy).is_some(), "the unscoped waiting control still completes");
        assert_eq!(network_records(&owner, diagnostic).len(), 1);
        assert!(launcher.records().is_empty(), "a queued request keeps its original diagnostics owner");
        assert!(current_still().is_none());

        // Restoring an initiator must also preserve the launcher's existing revocation floor.
        for i in 0..crate::schedule::PER_HOST {
            let _ = get(&format!("test://held/context-floor/filler-{i}.json"), Want::Json);
        }
        let floor = "test://held/context-floor/queued.json";
        let admitted = with_still(Arc::new(|| true), || get(floor, Want::Json));
        with_still(Arc::new(|| false), drain_held);
        assert!(matches!(admitted, State::Pending));
        assert!(!seen.lock().unwrap().iter().any(|url| url == floor));
        assert!(!lock().slots.contains_key(floor), "the launcher's revocation must not leave a shared tile failure");
        assert!(matches!(get(floor, Want::Json), State::Pending));
        drain_held();
        assert!(matches!(get(floor, Want::Json), State::Ready(_)));
        assert!(current_still().is_none());

        // A fetcher that drops a request unanswered (or panics) gives its server's place back:
        // more requests than the cap still all reach it, and each is forgotten, not stuck.
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        let (completed_tx, completed_rx) = mpsc::channel();
        set_fetcher(move |url, done| {
            if url.starts_with("test://lost/") {
                SEEN.fetch_add(1, Ordering::Relaxed);
                drop(done);
                completed_tx.send(()).unwrap();
            } else {
                done(Ok(b"1".to_vec()));
            }
        });
        for i in 0..3 * crate::schedule::PER_HOST {
            assert!(matches!(get(&format!("test://lost/{i}.json"), Want::Json), State::Pending));
        }
        for _ in 0..3 * crate::schedule::PER_HOST {
            receive(&completed_rx);
        }
        assert_eq!(SEEN.load(Ordering::Relaxed), 3 * crate::schedule::PER_HOST);
        assert!(peek("test://lost/0.json").is_none());

        // Waiting for news: a fetch never answered (another's, a slow server's) doesn't hold up
        // one waiting for what has come.
        static STUCK: Mutex<Vec<Done>> = Mutex::new(Vec::new());
        let (started_tx, started_rx) = mpsc::channel();
        set_fetcher(move |url, done| {
            if url.starts_with("test://stuck/") {
                STUCK.lock().unwrap().push(done);
                started_tx.send(()).unwrap();
            } else {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: complete the fake download asynchronously
                    done(Ok(b"1".to_vec()));
                });
            }
        });
        assert!(matches!(get("test://stuck/0.json", Want::Json), State::Pending));
        receive(&started_rx);
        let g = generation();
        assert!(matches!(get("test://news/0.json", Want::Json), State::Pending));
        let t = Instant::now();
        // (Another test's fetch landing may end a wait first.)
        while !matches!(get("test://news/0.json", Want::Json), State::Ready(_)) && t.elapsed() < Duration::from_secs(20) {
            wait_for_news(g, Duration::from_secs(20));
        }
        assert!(t.elapsed() < Duration::from_secs(5), "waited {:?} for the stuck fetch", t.elapsed());
        for done in std::mem::take(&mut *STUCK.lock().unwrap()) {
            done(Ok(b"1".to_vec()));
        }

        // Only a map tile's 404 is an expected answer: a picture that isn't a tile (a single
        // image, a layout's picture, a sprite sheet) and a style keep theirs.
        static OMITS: Mutex<Vec<(String, &'static [u16])>> = Mutex::new(Vec::new());
        let (completed_tx, completed_rx) = mpsc::channel();
        set_fetcher_omitting(move |url, done, omit| {
            OMITS.lock().unwrap().push((url, omit));
            done(Err("http status: 404".into()));
            completed_tx.send(()).unwrap();
        });
        let _ = get_tile("test://omit/tile.png", Want::Image);
        let _ = get_tile("test://omit/tile.pbf", Want::Vector);
        let _ = get("test://omit/picture.png", Want::Image);
        let _ = get("test://omit/style.json", Want::Json);
        for _ in 0..4 {
            receive(&completed_rx);
        }
        let omits = std::mem::take(&mut *OMITS.lock().unwrap());
        let omit = |name: &str| omits.iter().find(|(u, _)| u.ends_with(name)).map(|(_, o)| *o);
        assert_eq!(omit("tile.png"), Some(&[404, 410][..]));
        assert_eq!(omit("tile.pbf"), Some(&[404, 410][..]));
        assert_eq!(omit("picture.png"), Some(&[][..]));
        assert_eq!(omit("style.json"), Some(&[][..]));
        clear_fetcher();
    }

    #[test]
    fn concurrent_fetch_starts_without_waiting_for_another_threads_launch() {
        let _turn = crate::cache::turn();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        set_fetcher(move |url, done| {
            if url.starts_with("test://slow/") {
                started_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                done(Ok(b"{\"slow\": true}".to_vec()));
            } else {
                done(Ok(b"{\"fast\": true}".to_vec()));
            }
        });
        let thread_a = std::thread::spawn(|| {
            assert!(matches!(get("test://slow/1.json", Want::Json), State::Pending));
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        assert!(matches!(get("test://fast/1.json", Want::Json), State::Pending));
        let fast_ready_immediately = matches!(get("test://fast/1.json", Want::Json), State::Ready(_));

        release_tx.send(()).unwrap();
        thread_a.join().unwrap();

        assert!(fast_ready_immediately, "fast fetch on thread B was parked behind thread A's in-flight launch");
        assert!(matches!(get("test://fast/1.json", Want::Json), State::Ready(_)));
    }

    #[test]
    fn fetcher_panic_unwinds_launch_and_releases_queued_replacement() {
        let _turn = crate::cache::turn();
        wait(Duration::from_secs(5));
        assert_eq!(in_flight(), 0, "prior fetches should finish after wait");
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (panic_started_tx, panic_started_rx) = std::sync::mpsc::channel();
        let (panic_trigger_tx, panic_trigger_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let panic_trigger_rx = Arc::new(Mutex::new(panic_trigger_rx));

        let cap = crate::schedule::PER_HOST;
        let rx = release_rx.clone();
        let p_rx = panic_trigger_rx.clone();
        set_fetcher(move |url, done| {
            if url.contains("/slow_") {
                started_tx.send(()).unwrap();
                rx.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                done(Ok(b"{\"slow\": true}".to_vec()));
            } else if url.contains("/panic.json") {
                panic_started_tx.send(()).unwrap();
                p_rx.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
                panic!("simulated fetcher panic during launch");
            } else {
                done(Ok(b"{\"replacement\": true}".to_vec()));
            }
        });

        let mut threads = Vec::new();
        for i in 0..(cap - 1) {
            threads.push(std::thread::spawn(move || {
                let _ = get(&format!("test://samehost/slow_{i}.json"), Want::Json);
            }));
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }

        let panic_thread = std::thread::spawn(|| {
            let _ = get("test://samehost/panic.json", Want::Json);
        });
        panic_started_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let waiting_url = "test://samehost/waiting.json";
        assert!(matches!(get(waiting_url, Want::Json), State::Pending));

        panic_trigger_tx.send(()).unwrap();
        let _ = panic_thread.join();

        assert!(!lock().slots.contains_key(waiting_url));
        assert_eq!(in_flight(), cap - 1);

        assert!(matches!(get(waiting_url, Want::Json), State::Pending));
        assert!(matches!(get(waiting_url, Want::Json), State::Ready(_)));

        for _ in 0..(cap - 1) {
            release_tx.send(()).unwrap();
        }
        for t in threads {
            t.join().unwrap();
        }

        assert_eq!(in_flight(), 0);
    }

    #[test]
    fn release_unstarted_preserves_retained_outcome_and_bytes() {
        let _turn = crate::cache::turn();
        wait(Duration::from_secs(5));
        assert_eq!(in_flight(), 0, "prior fetches should finish after wait");
        clear();

        let url = "test://retained/tile.json";
        let payload = Arc::new(Payload::Json("{\"retained\": true}".into()));
        let initial_bytes = payload_bytes(&payload);
        {
            let mut c = lock();
            keep_for(&mut c, url, Entry::Ready(payload.clone(), initial_bytes, None), crate::address::Reach::Local);
            assert_eq!(c.bytes, initial_bytes);
        }

        {
            let mut c = lock();
            keep_for(&mut c, url, Entry::Pending, crate::address::Reach::Public);
            assert_eq!(c.bytes, initial_bytes);
            let slot = c.slots.get(url).unwrap();
            assert!(matches!(slot.entry, Entry::Pending));
            assert!(slot.other.is_some());
        }

        let starting_in_flight = in_flight();
        IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        let mut swept = Vec::new();
        let waiting = {
            let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
            let mut c = lock();
            let latest = c.latest.unwrap_or_else(Instant::now);
            let job = (Want::Json, Capture::current(), &[] as &'static [u16], 0u64, None, 0u64, crate::address::Reach::Public);
            let w = q
                .push(url.to_string(), job, |u| c.slots.get(u).map(|s| s.asked), latest, &mut swept)
                .expect("job should be scheduled immediately");
            forget_dropped(&mut c, &swept);
            w
        };
        assert_eq!(in_flight(), starting_in_flight + 1);

        release_unstarted(vec![waiting]);
        assert_eq!(in_flight(), starting_in_flight);

        {
            let c = lock();
            let slot = c.slots.get(url).expect("slot should be preserved");
            assert!(matches!(slot.entry, Entry::Ready(..)));
            assert_eq!(slot.ceiling, crate::address::Reach::Local);
            assert!(slot.other.is_none());
            assert_eq!(c.bytes, initial_bytes);
        }
    }

    #[test]
    fn release_unstarted_preserves_newer_pending_mbtiles_request_after_forget() {
        let _turn = crate::cache::turn();
        wait(Duration::from_secs(5));
        assert_eq!(in_flight(), 0, "prior fetches should finish after wait");
        clear();

        let archive = "/race-archive.mbtiles";
        let key = crate::mbtiles::template(archive).replace("{z}", "0").replace("{x}", "0").replace("{y}", "0");
        let old_epoch = crate::mbtiles::epoch();

        // An older unstarted job requested through the queue's normal path before the archive was forgotten
        let starting_in_flight = in_flight();
        IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
        let mut swept = Vec::new();
        let waiting = {
            let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
            let mut c = lock();
            let latest = c.latest.unwrap_or_else(Instant::now);
            let job = (Want::Vector, Capture::current(), &[] as &'static [u16], 0u64, None, old_epoch, crate::address::Reach::Local);
            let w = q
                .push(key.clone(), job, |u| c.slots.get(u).map(|s| s.asked), latest, &mut swept)
                .expect("job should be scheduled immediately");
            forget_dropped(&mut c, &swept);
            w
        };
        assert_eq!(in_flight(), starting_in_flight + 1);

        // Forget the archive: epoch increments, and old archive tiles are recorded as forgotten
        forget(archive);

        // A newer request arrives after the archive was forgotten, planting a new Pending slot
        {
            let mut c = lock();
            c.slots.insert(
                key.clone(),
                Slot {
                    entry: Entry::Pending,
                    ceiling: crate::address::Reach::Local,
                    other: None,
                    used: 0,
                    asked: Instant::now(),
                    epoch: 0,
                },
            );
        }

        // Release the older unstarted job. It must NOT clear the newer Pending slot.
        release_unstarted(vec![waiting]);
        assert_eq!(in_flight(), starting_in_flight);

        {
            let c = lock();
            let slot = c.slots.get(&key).expect("newer pending slot must be preserved");
            assert!(matches!(slot.entry, Entry::Pending));
        }
    }

    #[test]
    fn release_unstarted_safely_releases_stranded_queued_jobs_when_active_empties() {
        let _turn = crate::cache::turn();
        wait(Duration::from_secs(5));
        assert_eq!(in_flight(), 0, "prior fetches should finish after wait");
        clear();

        let starting_in_flight = in_flight();
        let cap = crate::schedule::PER_HOST;
        let mut swept = Vec::new();
        let mut active_jobs = Vec::new();

        let host = "strandedhost.test";
        // Fill active reservations for this host
        for i in 0..cap {
            let url = format!("test://{host}/active_{i}.json");
            IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
            let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
            let mut c = lock();
            let latest = c.latest.unwrap_or_else(Instant::now);
            let job = (Want::Json, Capture::current(), &[] as &'static [u16], 0u64, None, 0u64, crate::address::Reach::Public);
            c.slots.insert(
                url.clone(),
                Slot {
                    entry: Entry::Pending,
                    ceiling: crate::address::Reach::Public,
                    other: None,
                    used: 0,
                    asked: Instant::now(),
                    epoch: 0,
                },
            );
            let w = q
                .push(url, job, |u| c.slots.get(u).map(|s| s.asked), latest, &mut swept)
                .expect("active job should be scheduled immediately");
            forget_dropped(&mut c, &swept);
            active_jobs.push(w);
        }

        // Push two more jobs that exceed host capacity and become queued in waiting
        let waiting_1 = format!("test://{host}/waiting_1.json");
        let waiting_2 = format!("test://{host}/waiting_2.json");
        for url in [&waiting_1, &waiting_2] {
            IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
            let mut q = queue().lock().unwrap_or_else(|e| e.into_inner());
            let mut c = lock();
            let latest = c.latest.unwrap_or_else(Instant::now);
            let job = (Want::Json, Capture::current(), &[] as &'static [u16], 0u64, None, 0u64, crate::address::Reach::Public);
            c.slots.insert(
                url.clone(),
                Slot {
                    entry: Entry::Pending,
                    ceiling: crate::address::Reach::Public,
                    other: None,
                    used: 0,
                    asked: Instant::now(),
                    epoch: 0,
                },
            );
            let w = q.push(url.clone(), job, |u| c.slots.get(u).map(|s| s.asked), latest, &mut swept);
            assert!(w.is_none(), "job should be queued in waiting because host is at capacity");
            forget_dropped(&mut c, &swept);
        }

        assert_eq!(in_flight(), starting_in_flight + cap + 2);
        assert_eq!(queue().lock().unwrap().waiting(), 2);

        // When all active unstarted jobs unwind and are released, active reservations drop to 0.
        // The remaining queued jobs must be safely drained and released, rather than stranded.
        release_unstarted(active_jobs);

        assert_eq!(in_flight(), starting_in_flight);
        assert_eq!(queue().lock().unwrap().waiting(), 0);
        assert!(!lock().slots.contains_key(&waiting_1));
        assert!(!lock().slots.contains_key(&waiting_2));
    }

    #[test]
    fn post_json_enforces_public_reach_while_post_json_named_allows_local() {
        let _turn = turn();
        let seen: Arc<Mutex<Vec<(String, crate::address::Reach)>>> = Arc::default();
        let log = seen.clone();
        set_poster(move |url, ceiling, _body, done| {
            log.lock().unwrap().push((url, ceiling));
            done(Ok(b"{}".to_vec()));
        });

        for bad in [
            "http://127.0.0.1:8080/search",
            "http://localhost:8080/search",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.1/search",
        ] {
            let out: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
            let slot = out.clone();
            post_json(bad, "{}".into(), Box::new(move |r| *slot.lock().unwrap() = Some(r)));
            assert!(out.lock().unwrap().as_ref().is_some_and(Result::is_err), "{bad} should be refused");
        }
        assert!(seen.lock().unwrap().is_empty(), "private targets must not reach the poster");

        let out: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
        let slot = out.clone();
        post_json("https://example.com/search", "{}".into(), Box::new(move |r| *slot.lock().unwrap() = Some(r)));
        assert!(out.lock().unwrap().as_ref().is_some_and(Result::is_ok));

        let out: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
        let slot = out.clone();
        post_json_named("http://127.0.0.1:8080/search", "{}".into(), Box::new(move |r| *slot.lock().unwrap() = Some(r)));
        assert!(out.lock().unwrap().as_ref().is_some_and(Result::is_ok));

        let recorded = seen.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                ("https://example.com/search".to_string(), crate::address::Reach::Public),
                ("http://127.0.0.1:8080/search".to_string(), crate::address::Reach::Local),
            ]
        );
    }

    #[test]
    fn download_public_and_restrict_to_public_enforce_public_ceiling() {
        let _turn = turn();
        let seen: Arc<Mutex<Vec<(String, crate::address::Reach)>>> = Arc::default();
        let log = seen.clone();
        set_fetcher_with_origin(move |url, ceiling, done, _| {
            log.lock().unwrap().push((resource_of(&url).to_string(), ceiling));
            let origin = crate::address::Origin { url: resource_of(&url).to_string(), reach: ceiling };
            done(Ok(Fetched { validators: Default::default(), bytes: b"{}".to_vec(), origin }));
        });
        let head_seen: Arc<Mutex<Vec<(String, crate::address::Reach)>>> = Arc::default();
        let head_log = head_seen.clone();
        set_header(move |url, ceiling, done| {
            head_log.lock().unwrap().push((url, ceiling));
            done(Ok(Head::default()));
        });

        for bad in [
            "http://127.0.0.1:8080/item.json",
            "http://localhost:8080/item.json",
            "http://169.254.169.254/latest",
            "http://192.168.1.10/item.json",
        ] {
            let out: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
            let slot = out.clone();
            download_public(bad, Box::new(move |r| *slot.lock().unwrap() = Some(r)));
            assert!(out.lock().unwrap().as_ref().is_some_and(Result::is_err), "{bad} should be refused");
        }
        assert!(seen.lock().unwrap().is_empty());

        let out: Arc<Mutex<Option<Result<Vec<u8>, String>>>> = Arc::default();
        let slot = out.clone();
        download_public("https://example.com/item.json", Box::new(move |r| *slot.lock().unwrap() = Some(r)));
        assert!(out.lock().unwrap().as_ref().is_some_and(Result::is_ok));
        assert_eq!(seen.lock().unwrap().pop(), Some(("https://example.com/item.json".into(), crate::address::Reach::Public)));

        let tif = "https://example.com/scene.tif";
        restrict_to_public(tif);
        assert_eq!(ceiling_for(tif), crate::address::Reach::Public);
        assert_eq!(ceiling_for(&format!("cog:0/0/0@{tif}#bands=1")), crate::address::Reach::Public);
        head(tif, Box::new(|_| {}));
        fetch_counted(format!("{tif}{RANGE}0-65535"), Box::new(|_| {}));
        assert_eq!(head_seen.lock().unwrap().pop(), Some((tif.into(), crate::address::Reach::Public)));
        assert_eq!(seen.lock().unwrap().pop(), Some((tif.into(), crate::address::Reach::Public)));

        allow_named(tif);
        assert_eq!(ceiling_for(tif), crate::address::Reach::Local);
    }

    /// While a thread's requests are held to the internet (a plugin's command), an address with
    /// nothing recorded of it, as a listing or search derived from the one given, is read only
    /// from the internet: one on this computer is refused, and read again once the hold ends.
    #[test]
    fn a_held_thread_reads_only_from_the_internet() {
        let _turn = turn();
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string();
        let base = serve(vec![ok.clone(), ok]);
        let derived = format!("{base}/api/collections");
        assert_eq!(ceiling_for(&derived), crate::address::Reach::Local);
        let held = held_to_public(true, || {
            held_to_public(false, || assert_eq!(ceiling_for(&derived), crate::address::Reach::Public, "nested, still held"));
            // A worker carrying the request context on, as readers carry cancellation, is held.
            let context = current_still();
            let worker = derived.clone();
            let ceiling = std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || with_optional_still(context, || ceiling_for(&worker)))
                    .unwrap()
                    .join()
                    .unwrap()
            });
            assert_eq!(ceiling, crate::address::Reach::Public, "a worker carrying the context");
            download_blocking(&derived)
        });
        let e = held.unwrap_err();
        assert!(e.contains("local network"), "{e}");
        assert_eq!(ceiling_for(&derived), crate::address::Reach::Local, "the hold ends with it");
        assert_eq!(download_blocking(&derived).unwrap(), b"ok");
    }

    /// A read begun while its resource could reach the local network, and answered after a web
    /// document restricted it to public addresses, is not kept for a public read (#2055).
    #[test]
    fn a_read_begun_before_its_resource_was_restricted_is_not_kept() {
        let _turn = turn();
        let key = "https://restricted-land.test/tile.png";
        let asked = crate::mbtiles::epoch();
        restrict_to_public(key);
        land(key, Some(Entry::Ready(Arc::new(Payload::Empty), 64, None)), asked, crate::address::Reach::Local);
        assert!(peek(key).is_none(), "a read begun before the restriction was kept");
        // Begun under the restriction (its pending slot is the public one, as `request` leaves it), its
        // answer is kept as it always was.
        keep_for(&mut lock(), key, Entry::Pending, crate::address::Reach::Public);
        land(key, Some(Entry::Ready(Arc::new(Payload::Empty), 64, None)), asked, crate::address::Reach::Public);
        assert!(peek(key).is_some(), "a read begun under the restriction wasn't kept");
        forget(key);
    }

    #[test]
    fn public_template_matches_only_its_own_authority_and_never_evicts_restrictions() {
        let _turn = turn();
        restrict_to_public("https://{s}.tiles.example/{z}/{x}/{y}.png");
        assert_eq!(ceiling_for("https://a.tiles.example/4/5/6.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://a.tiles.example/4/5/6.png"), crate::address::Reach::Local);
        assert_eq!(ceiling_for("https://192.168.1.5/logo.png"), crate::address::Reach::Local);
        assert_eq!(ceiling_for("https://192.168.1.5/4/5/6.png"), crate::address::Reach::Local);
        allow_named("https://192.168.1.5/logo.png");
        assert_eq!(ceiling_for("https://192.168.1.5/logo.png"), crate::address::Reach::Local);

        let first_exact = "https://cdn.example/early-cog.tif";
        let first_tpl = "https://dated.example/{YYYY}/{MM}/{DD}.tif";
        restrict_to_public(first_exact);
        restrict_to_public(first_tpl);
        assert!(!take_public_only_full(), "nothing to say before the table fills");
        for i in 0..(MAX_PUBLIC_TEMPLATES + 8) {
            restrict_to_public(&format!("https://t{i}.example/{{z}}/{{x}}/{{y}}.png"));
        }
        for i in 0..(MAX_PUBLIC_ONLY + 8) {
            restrict_to_public(&format!("https://e.example/asset-{i}.tif"));
        }
        // Overflow moves old entries into bounded Bloom filters without locking unrelated URLs into Public.
        assert!(!take_public_only_full(), "overflow bloom avoids permanent saturation");
        assert_eq!(ceiling_for(first_exact), crate::address::Reach::Public);
        assert_eq!(ceiling_for("https://dated.example/2025/01/15.tif"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("https://t0.example/4/5/6.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("https://e.example/asset-0.tif"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("https://unseen.example/other.tif"), crate::address::Reach::Local, "unseen URL stays Local");
        // User-named LAN templates allow their expanded tile URLs even alongside restrictions.
        allow_named("http://192.168.1.5/{z}/{x}/{y}.png");
        assert_eq!(ceiling_for("http://192.168.1.5/4/5/6.png"), crate::address::Reach::Local);
        // Restricting a specific expanded tile still overrides an earlier named template.
        restrict_to_public("http://192.168.1.5/9/1/2.png");
        assert_eq!(ceiling_for("http://192.168.1.5/9/1/2.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://192.168.1.5/4/5/6.png"), crate::address::Reach::Local);
        allow_named("https://192.168.1.5/logo.png");
        assert_eq!(ceiling_for("https://192.168.1.5/logo.png"), crate::address::Reach::Local);
    }

    #[test]
    fn archive_epochs_share_resource_key_and_reclaim_with_floor() {
        let mut epochs = ArchiveEpochs::default();
        let raw_archive = "https://example.com/tiles.pmtiles";
        let tile_url = format!("pmtiles:3/2/1@{raw_archive}");
        let range_url = format!("{raw_archive}#rustgis-range=0-15");
        assert_eq!(epochs.get(raw_archive), 0);
        assert_eq!(epochs.get(&tile_url), 0);
        // Reloading by a tile/range spelling updates the canonical resource seen by every lookup.
        epochs.bump(&tile_url, 1);
        assert_eq!(epochs.get(raw_archive), 1);
        assert_eq!(epochs.get(&tile_url), 1);
        assert_eq!(epochs.get(&range_url), 1);
        let pre_reclaim_epoch = epochs.get(raw_archive);
        // Pushing past MAX_ARCHIVE_EPOCHS reclaims the oldest entries and raises `floor`, so a
        // stale completion captured at `pre_reclaim_epoch` is still rejected.
        for i in 2..=(MAX_ARCHIVE_EPOCHS as u64 + 16) {
            epochs.bump(&format!("https://example.com/archive-{i}.pmtiles"), i);
        }
        assert!(epochs.entries.len() <= MAX_ARCHIVE_EPOCHS, "entries stay bounded: {}", epochs.entries.len());
        assert!(epochs.floor > pre_reclaim_epoch, "floor must advance past reclaimed epoch");
        assert_ne!(epochs.get(raw_archive), pre_reclaim_epoch, "stale pre-reclaim epoch must not match");
        assert!(epochs.get(raw_archive) >= epochs.floor);
    }
    #[test]
    fn direct_warp_and_authority_changing_expansions_keep_public_reach() {
        let _turn = turn();
        let base = "https://direct.example/wms";
        restrict_to_public(&format!("{base}#rustgis-warp=0/0/0;crs=3857"));
        assert_eq!(ceiling_for(base), crate::address::Reach::Public);
        let template = "https://{s}.tiles.example/{z}/{x}/{y}.png";
        restrict_to_public(template);
        for sub in ["192.168.1.5/x?", "127.0.0.1/path#", "user@10.0.0.1/?"] {
            let expanded = crate::template::expand(template, crate::template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[sub.into()]);
            assert_eq!(ceiling_for(&expanded), crate::address::Reach::Public, "{expanded}");
        }
    }

    #[test]
    fn restricting_an_alias_forgets_completed_local_tiles() {
        let _turn = turn();
        let base = "https://alias.example/scene.tif";
        let tile = format!("cog:0/0/0@{base}");
        land(&tile, Some(Entry::Ready(Arc::new(Payload::Empty), 64, None)), crate::mbtiles::epoch(), crate::address::Reach::Local);
        assert!(peek(&tile).is_some());
        restrict_to_public(&crate::s3::anonymous(base));
        assert!(peek(&tile).is_none());
        assert!(!lock().slots.contains_key(&tile));
    }

    #[test]
    fn originless_local_cache_entries_are_not_reused_by_public_documents() {
        let _turn = turn();
        let url = "https://cache.example/scene.tif";
        land(url, Some(Entry::Ready(Arc::new(Payload::Empty), 64, None)), crate::mbtiles::epoch(), crate::address::Reach::Local);
        let origin = crate::address::Origin::named("https://catalog.example/item.json");
        assert!(peek_from(url, Some(&origin)).is_none());
        set_fetcher_with_origin(|_, ceiling, done, _| {
            assert_eq!(ceiling, crate::address::Reach::Public);
            done(Err("public retry".into()));
        });
        assert!(!matches!(request(url, Want::Json, &[], Some(&origin)).0, State::Ready(_)));
        forget(url);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn blocking_get_and_post_keep_observed_local_origin() {
        let _turn = turn();
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec();
        let (base, _) = serve_recorded(vec![answer.clone(), answer]);
        let url = base.replace("127.0.0.1", "localhost");
        let get = download_blocking_with_origin(&url).unwrap();
        assert_eq!(get.origin.reach(), crate::address::Reach::Local);
        let post = post_json_named_blocking_with_origin(&url, "{}").unwrap();
        assert_eq!(post.origin.reach(), crate::address::Reach::Local);
        assert_eq!(post.bytes, b"{}");
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_vec();
        let (base, _) = serve_recorded(vec![answer]);
        let listener = base.trim_start_matches("http://").parse().unwrap();
        let agent = native::fixture_agent(listener, listener, false);
        let fetched =
            native::post_fetched_with(&agent, "http://internal.example/search", &Post::json("{}".into()), crate::address::Reach::Local)
                .unwrap();
        assert_eq!(fetched.origin.reach(), crate::address::Reach::Local);
    }
    #[test]
    fn switch_delimiters_do_not_split_a_restricted_template_authority() {
        let _turn = turn();
        let template = "http://{switch:127.0.0.1,unused/}/{z}/{x}/{y}.png";
        restrict_to_public(template);
        let tile = crate::template::expand(template, crate::template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
        assert_eq!(ceiling_for(&tile), crate::address::Reach::Public);
        assert!(matches!(get_tile(&tile, Want::Image), State::Failed(_)));
    }
    #[test]
    fn unclosed_authority_placeholders_do_not_hide_a_local_host() {
        let _turn = turn();
        assert!(split_url_parts("http://a{b@10.0.0.5/x").is_none());
        let template = "http://a{b@10.0.0.5/{z}/{x}/{y}.png";
        restrict_to_public(template);
        let tile = crate::template::expand(template, crate::template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
        assert_eq!(ceiling_for(&tile), crate::address::Reach::Public);
        assert!(matches!(get_tile(&tile, Want::Image), State::Failed(_)));
    }

    #[test]
    fn byte_range_overflow_is_rejected() {
        assert_eq!(range_len(5, 5), Some(1));
        assert_eq!(range_len(10, 5), None);
        assert_eq!(range_len(0, u64::MAX), None);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _turn = turn();
            let (tx, rx) = std::sync::mpsc::channel();
            let url = format!("https://example.invalid/data.bin{RANGE}0-{}", u64::MAX);
            native::fetch_reached(url, crate::address::Reach::Public, Box::new(move |r| tx.send(r.map_err(|(e, _)| e)).unwrap()), &[]);
            let err = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap_err();
            assert!(err.contains("overflows"), "{err}");
        }
    }
    /// A refusal as the bytes a test server sends.
    #[cfg(not(target_arch = "wasm32"))]
    fn refusal(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
        out.extend_from_slice(body);
        out
    }

    /// A command's download says what the server answered (#3892): the start of its answer after the
    /// status, flattened so no `{` or `[` is left for the redaction every error goes through to omit,
    /// with the wait it asked for last, where it is read back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refused_download_says_what_the_server_answered() {
        let _turn = crate::cache::turn();
        let json = br#"{"code":"harmony.RequestValidationError","description":"subset lat is outside"}"#;
        let base = serve_bytes(vec![
            refusal("400 Bad Request", "Content-Type: application/json\r\n", json),
            refusal("503 Service Unavailable", "Retry-After: 30\r\n", b"Service busy"),
            refusal("404 Not Found", "", b""),
            refusal("500 Oops", "", b"  \n "),
            refusal("502 Bad Gateway", "Content-Type: text/html\r\n", b"<html><head><title>Bad gateway here</title></head></html>"),
            refusal("500 Oops", "", b"nothing (retry after 99 s)"),
            refusal("429 Slow", "Retry-After: 7\r\n", b"wait (retry after 99 s)"),
        ]);
        let ask = |path: &str| download_blocking_within(&format!("{base}/{path}"), 1024, std::time::Duration::from_secs(5)).unwrap_err();
        let e = ask("a");
        assert_eq!(e, r#"http status: 400: "code":"harmony.RequestValidationError","description":"subset lat is outside""#);
        assert_eq!(http_status(&e), Some(400));
        let e = ask("b");
        assert_eq!(e, "http status: 503: Service busy (retry after 30 s)");
        assert_eq!((http_status(&e), retry_after(&e)), (Some(503), Some(Duration::from_secs(30))));
        // Nothing to say: the bare status, as before.
        assert_eq!(ask("c"), "http status: 404");
        assert_eq!(ask("d"), "http status: 500");
        assert_eq!(ask("e"), "http status: 502: Bad gateway here");
        // A body that holds the text of a wait is not one: its words stay, without parentheses, the wait
        // is read by, and the header's wait is the one read.
        let e = ask("f");
        assert_eq!((e.as_str(), http_status(&e)), ("http status: 500: nothing retry after 99 s", Some(500)));
        let e = ask("g");
        assert_eq!(e, "http status: 429: wait retry after 99 s (retry after 7 s)");
        assert_eq!((http_status(&e), retry_after(&e)), (Some(429), Some(Duration::from_secs(7))));
    }

    /// The asked-for status and wait are read from a text that holds an excerpt.
    #[test]
    fn http_status_reads_a_text_with_an_excerpt() {
        assert_eq!(http_status("http status: 404: Not here"), Some(404));
        assert_eq!(http_status("HTTP 403: no"), Some(403));
        assert_eq!(http_status("http status: 429: slow down (retry after 30 s)"), Some(429));
        assert_eq!(retry_after("http status: 429: slow down (retry after 30 s)"), Some(Duration::from_secs(30)));
        assert_eq!(http_status("http status: 4040: x"), None);
        assert_eq!(http_status("http status: 40x: x"), None);
        assert_eq!(http_status("http status: 404:x"), None);
        assert_eq!(http_status("https://x.org/404: timed out"), None);
        // A refusal is not a timeout, whatever the server said.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let e = "http status: 504: Gateway Timeout".to_string();
            assert_eq!(large_file_hint(e.clone()), e);
            assert!(large_file_hint("timed out".into()).contains("a large file"));
        }
    }

    /// A refusal to a request that carried a login keeps the server's answer when it repeats nothing the
    /// request carried, and the status alone when it does: the token itself, in a form a pattern may miss
    /// (JSON escapes, a bearer's token part, a percent-encoded copy, cut at the excerpt's end), a header.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_to_a_login_keeps_its_answer_unless_it_repeats_a_secret() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let token = "tok/en-abc123/xyz";
        let cut = format!("{} {token}", "x".repeat(190));
        let answers: Vec<(&str, Vec<u8>, bool)> = vec![
            ("clean", refusal("400 Bad Request", "", b"bad subset"), true),
            ("body", refusal("400 Bad Request", "", format!("you sent {token}").as_bytes()), false),
            ("escaped", refusal("400 Bad Request", "", format!(r#"{{"error":"bad {}"}}"#, token.replace('/', "\\/")).as_bytes()), false),
            ("header", refusal("400 Bad Request", &format!("X-Request-Id: {token}\r\n"), b"bad subset"), false),
            ("cut", refusal("400 Bad Request", "", cut.as_bytes()), false),
            ("bearer part", refusal("400 Bad Request", "", b"Bearer tok/en-abc123/xyz was refused"), false),
        ];
        let (base, _asked) = serve_recorded(answers.iter().map(|(_, a, _)| a.clone()).collect());
        let binding = logins::activate(&base, "refusal-echo", Method::Header("X-Key".into()), token, true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data")).unwrap();
        for (name, _, kept) in &answers {
            let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
            assert_eq!(failure.reason, crate::failure::Reason::Status(400), "{name}");
            assert_eq!(failure.answer.is_some(), *kept, "{name}: {failure:?}");
            let shown = format!("{failure:?} {}", failure.text());
            assert!(!shown.contains("abc123"), "{name}: {shown}");
            assert_eq!(failure.text(), if *kept { "http status: 400: bad subset" } else { "http status: 400" }, "{name}");
        }
        assert!(logins::deactivate(&binding));
    }

    /// A query login, its value echoed percent-encoded, and a bearer login, its token echoed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_to_a_query_or_bearer_login_drops_an_echoed_copy() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let (base, _asked) = serve_recorded(vec![
            refusal("403 Forbidden", "", b"key a%20b%26c is not allowed"),
            refusal("403 Forbidden", "", b"key a%20b%26c is not allowed"),
            refusal("403 Forbidden", "", b"unknown key"),
        ]);
        let binding = logins::activate(&base, "refusal-query", Method::Query("api_key".into()), "a b&c", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data")).unwrap();
        let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
        assert!(failure.answer.is_none() && failure.text() == "http status: 403", "{failure:?}");
        let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
        assert!(failure.answer.is_none(), "{failure:?}");
        let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
        assert_eq!(failure.text(), "http status: 403: unknown key");
        assert!(logins::deactivate(&binding));
        // A bearer token's own part, without its scheme word.
        let (base, _asked) = serve_recorded(vec![
            refusal("403 Forbidden", "", b"token zz-bearer-77 has expired"),
            refusal("403 Forbidden", "", b"the token has expired"),
        ]);
        let binding =
            logins::activate(&base, "refusal-bearer", Method::Header("Authorization".into()), "Bearer zz-bearer-77", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data")).unwrap();
        assert_eq!(native::get_detailed(&native::agent(), &url).unwrap_err().text(), "http status: 403");
        assert_eq!(native::get_detailed(&native::agent(), &url).unwrap_err().text(), "http status: 403: the token has expired");
        assert!(logins::deactivate(&binding));
    }

    /// An address's own user, password and secret query values count as carried: a server repeating
    /// one has its answer left out, one that doesn't has it kept.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_that_repeats_the_address_secrets_is_status_only() {
        let _turn = crate::cache::turn();
        let (base, _asked) = serve_recorded(vec![
            refusal("401 Unauthorized", "", b"bad api key SEKRET-1"),
            refusal("401 Unauthorized", "", b"bad api key SEKRET%2D1"),
            refusal("401 Unauthorized", "", b"bad api key"),
            refusal("401 Unauthorized", "", b"user robert has no access"),
            refusal("401 Unauthorized", "", b"password pw-9 is wrong"),
            refusal("401 Unauthorized", "", b"bad api key"),
        ]);
        let agent = native::agent();
        let get = |url: &str| native::get_detailed(&agent, url).unwrap_err().text();
        assert_eq!(get(&format!("{base}/x?api_key=SEKRET-1")), "http status: 401");
        assert_eq!(get(&format!("{base}/x?api_key=SEKRET%2D1")), "http status: 401");
        assert_eq!(get(&format!("{base}/x?api_key=SEKRET-1")), "http status: 401: bad api key");
        let with_user = base.replacen("http://", "http://robert:pw-9@", 1);
        assert_eq!(get(&format!("{with_user}/x")), "http status: 401");
        assert_eq!(get(&format!("{with_user}/x")), "http status: 401");
        // A parameter that is no secret is not one.
        assert_eq!(get(&format!("{base}/x?layer=SEKRET-1")), "http status: 401: bad api key");
    }

    /// A secret echoed with its characters written as percent escapes, in either case of hex digit, is an
    /// echo; an escape that isn't a secret's is just text, and the answer keeps its excerpt.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_that_echoes_a_secret_with_percent_escapes_is_status_only() {
        let _turn = crate::cache::turn();
        let (base, _asked) = serve_recorded(vec![
            refusal("401 Unauthorized", "", b"bad key ab%2Fcd-7788"),
            refusal("401 Unauthorized", "", b"bad key ab%2fcd-7788"),
            refusal("401 Unauthorized", "", b"{\"key\":\"ab%2fcd\\u002d7788\"}"),
            refusal("401 Unauthorized", "", b"bad key %41 and %zz"),
            // An escape the shown text makes: its `( )` are dropped, so `%2(f)` is shown as `%2f`.
            refusal("401 Unauthorized", "", b"bad key ab%2(f)cd-7788"),
        ]);
        let agent = native::agent();
        let get = |url: &str| native::get_detailed(&agent, url).unwrap_err().text();
        let url = format!("{base}/x?api_key=ab/cd-7788");
        assert_eq!(get(&url), "http status: 401");
        assert_eq!(get(&url), "http status: 401");
        assert_eq!(get(&url), "http status: 401");
        assert_eq!(get(&url), "http status: 401: bad key %41 and %zz");
        assert_eq!(get(&url), "http status: 401");
    }

    /// The excerpt is checked as it is shown: an HTML page's character references are decoded for it, so a
    /// password with an `&` echoed as `&amp;` is still an echo.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_that_echoes_a_secret_through_an_entity_is_status_only() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        let page = |t: &str| refusal("403 Forbidden", "Content-Type: text/html\r\n", format!("<html><title>{t}</title></html>").as_bytes());
        let (base, _asked) =
            serve_recorded(vec![page("key p&amp;ss-77 is wrong"), page("key p&#39;ss-77 is wrong"), page("the key is wrong")]);
        // No login: the address's own key, which nothing else would catch.
        let (plain, _asked) = serve_recorded(vec![page("key p&amp;ss-77 is wrong")]);
        let keyed = native::get_detailed(&native::agent(), &format!("{plain}/x?api_key=p%26ss-77")).unwrap_err();
        assert_eq!(keyed.text(), "http status: 403", "{keyed:?}");
        let binding = logins::activate(&base, "refusal-entity", Method::Header("X-Key".into()), "p&ss-77", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data")).unwrap();
        assert_eq!(native::get_detailed(&native::agent(), &url).unwrap_err().text(), "http status: 403");
        assert!(logins::deactivate(&binding));
        let binding = logins::activate(&base, "refusal-entity-2", Method::Header("X-Key".into()), "p'ss-77", true).unwrap();
        let url = logins::bind(&binding, &format!("{base}/data")).unwrap();
        let failure = native::get_detailed(&native::agent(), &url).unwrap_err();
        assert!(failure.answer.is_none() && failure.text() == "http status: 403", "{failure:?}");
        assert_eq!(native::get_detailed(&native::agent(), &url).unwrap_err().text(), "http status: 403: the key is wrong");
        assert!(logins::deactivate(&binding));
    }

    /// An address's user and password go out as a Basic `Authorization` header, which a server may echo
    /// back as the base64 of `user:password`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_that_echoes_the_basic_header_of_an_address_is_status_only() {
        let _turn = crate::cache::turn();
        let sent = crate::logins::basic("robert", "pw-9");
        let (base, _asked) = serve_recorded(vec![
            refusal("401 Unauthorized", "", format!("you sent {sent}").as_bytes()),
            refusal("401 Unauthorized", "", format!("you sent {}", sent.trim_start_matches("Basic ")).as_bytes()),
            refusal("401 Unauthorized", "", b"you sent nothing"),
        ]);
        let with_user = base.replacen("http://", "http://robert:pw-9@", 1);
        let agent = native::agent();
        let get = || native::get_detailed(&agent, &format!("{with_user}/x")).unwrap_err().text();
        assert_eq!(get(), "http status: 401");
        assert_eq!(get(), "http status: 401");
        assert_eq!(get(), "http status: 401: you sent nothing");
    }

    /// A JSON string may spell any character `\uXXXX`, so an answer can repeat a key without its text ever
    /// holding the key: the answer is checked as the strings read.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_that_escapes_a_secret_in_json_is_status_only() {
        let _turn = crate::cache::turn();
        let (base, _asked) = serve_recorded(vec![
            refusal("400 Bad Request", "", br#"{"error":"bad \u0053ec-ret-77x"}"#),
            refusal("400 Bad Request", "", br#"{"error":"bad \ud83d\ude00 \u0053ec\u002dret\u002d77x"}"#),
            refusal("400 Bad Request", "", br#"{"error":"bad \u0053ec-ret-78y \ud83d"}"#),
        ]);
        let agent = native::agent();
        let get = || native::get_detailed(&agent, &format!("{base}/x?api_key=Sec-ret-77x")).unwrap_err().text();
        assert_eq!(get(), "http status: 400");
        assert_eq!(get(), "http status: 400");
        assert_eq!(get(), r#"http status: 400: "error":"bad \u0053ec-ret-78y \ud83d""#);
        assert_eq!(native::json_unescaped(r#"a\u0041\/\"\\\n\ud83d\ude00\ud83d\u00e9\uZZ\u00"#), "aA/\"\\\n\u{1f600}\u{e9}uZZu00");
    }

    /// What the secrets a request sends are, as a refusal may repeat them: a Basic header's user and
    /// password too, not only its base64.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_basic_header_carries_its_user_and_password() {
        let basic = crate::logins::basic("alice", "hunter-22");
        let carried: Vec<String> = native::header_secrets(&basic).collect();
        for part in [basic.as_str(), basic.trim_start_matches("Basic "), "alice:hunter-22", "alice", "hunter-22"] {
            assert!(carried.iter().any(|c| c == part), "{part} in {carried:?}");
        }
        let carried: Vec<String> = native::header_secrets("Bearer tok-1").collect();
        assert_eq!(carried, ["Bearer tok-1", "tok-1"]);
    }

    /// A login revoked while its request waits no longer has redaction patterns: what the request carried
    /// is still kept from the refusal and from the diagnostics, for a query login (whose key is in the
    /// request's address, not the one asked for) and a Basic one (its password is inside its header).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_login_revoked_while_its_request_waits_is_not_echoed() {
        let _turn = crate::cache::turn();
        use crate::logins::{self, Method};
        use rustgis_data::diagnostics::{Capture, Filter, History};
        use std::io::Write;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        // (method, value, the start's query, what the refusal's `x-request-id` says, a part of it that must not reach the failure)
        let cases = [
            (Method::Query("kk".into()), "query-secret-77".to_string(), "", "query-secret-77", "query-secret-77"),
            // The address already holds the pair the login sets: the key is the same, so not "added".
            (Method::Query("kk".into()), "needle-8642".to_string(), "?kk=needle-8642", "needle-8642", "needle-8642"),
            (Method::Header("Authorization".into()), logins::basic("alice", "hunter-2299"), "", "hunter-2299", "hunter-2299"),
            // A password with a character a form writes as `%2F`.
            (Method::Header("Authorization".into()), logins::basic("alice", "hunter/2299"), "", "hunter%2F2299", "2F2299"),
            // The same with its hex digits in lower case, and a Bearer token with a `/`.
            (Method::Header("Authorization".into()), logins::basic("alice", "hunter/2299"), "", "hunter%2f2299", "2f2299"),
            (Method::Header("Authorization".into()), "Bearer ab/cd-7788".to_string(), "", "ab%2Fcd-7788", "2Fcd-7788"),
            (Method::Header("Authorization".into()), "Bearer ab/cd-7788".to_string(), "", "ab%2fcd-7788", "2fcd-7788"),
            // Spelled as a JSON string reads: `\u0068` is `h`.
            (Method::Header("Authorization".into()), logins::basic("alice", "hunter-2299"), "", "@u0068unter-2299", "unter-2299"),
            // A password with spaces, echoed with more: a kept header is stored with its spaces collapsed.
            (
                Method::Header("Authorization".into()),
                logins::basic("alice", "alpha beta gamma"),
                "",
                "alpha  beta  gamma",
                "alpha beta gamma",
            ),
            // A password that is a kept header's whole line, as the diagnostics write it.
            (
                Method::Header("Authorization".into()),
                logins::basic("alice", "x-request-id: request-1155"),
                "",
                "request-1155",
                "x-request-id: request-1155",
            ),
        ];
        for (method, value, start, echoed, needle) in cases {
            let echoed = echoed.replace("@u", &format!("{}u", char::from(92)));
            let said = echoed.clone();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let (received_tx, received_rx) = channel();
            let (release_tx, release_rx) = channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_request(&mut stream);
                received_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                write!(stream, "HTTP/1.1 403 Forbidden\r\nx-request-id: {echoed}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            });
            let binding = logins::activate(&base, "revoked-in-flight", method, &value, true).unwrap();
            let url = logins::bind(&binding, &format!("{base}/start{start}")).unwrap();
            let history = History::default();
            let _scope = history.enter();
            let capture = Capture::current();
            let worker = std::thread::spawn(move || {
                let _scope = capture.enter();
                native::get_detailed(&native::agent(), &url)
            });
            received_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(logins::deactivate(&binding));
            release_tx.send(()).unwrap();
            let failure = worker.join().unwrap().unwrap_err();
            server.join().unwrap();
            let records = history.records();
            let text = format!("{failure:?} {} {records:?}", history.report(Filter::All));
            assert!(!text.contains(needle), "{said} reached the failure or diagnostics: {text}");
        }
    }

    /// A short secret (a key of 3 characters, a 2-character password) is looked for as a word, a longer one
    /// anywhere: an answer that says `key abc` repeats a key `abc`, one that says `abcdef` or `pwned`
    /// doesn't repeat `abc` or `pw`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_short_secret_is_an_echo_only_as_a_word() {
        let _turn = crate::cache::turn();
        let (base, _asked) = serve_recorded(vec![
            refusal("401 Unauthorized", "", b"key abc is wrong"),
            refusal("401 Unauthorized", "", b"key abcdef is wrong"),
            refusal("401 Unauthorized", "", b"password pw"),
            refusal("401 Unauthorized", "", b"pwned"),
            refusal("401 Unauthorized", "", b"(pw)"),
        ]);
        let agent = native::agent();
        let get = |url: &str| native::get_detailed(&agent, url).unwrap_err().text();
        assert_eq!(get(&format!("{base}/x?key=abc")), "http status: 401");
        assert_eq!(get(&format!("{base}/x?key=abc")), "http status: 401: key abcdef is wrong");
        let with_user = base.replacen("http://", "http://bob:pw@", 1);
        assert_eq!(get(&format!("{with_user}/x")), "http status: 401");
        assert_eq!(get(&format!("{with_user}/x")), "http status: 401: pwned");
        assert_eq!(get(&format!("{with_user}/x")), "http status: 401");
    }

    /// What a refusal's answer is allowed to be: a body past what is read, bytes that aren't UTF-8 and
    /// a status the caller expects.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_excerpt_is_bounded_and_an_expected_status_reads_none() {
        let _turn = crate::cache::turn();
        let long = "y".repeat(100_000);
        let base = serve_bytes(vec![
            refusal("400 Bad Request", "", long.as_bytes()),
            refusal("400 Bad Request", "", b"ok \xff\xfe end"),
            refusal("404 Not Found", "", b"gone"),
            refusal("404 Not Found", "", b"gone"),
        ]);
        let within = std::time::Duration::from_secs(5);
        let e = download_blocking_within(&format!("{base}/a"), 1024, within).unwrap_err();
        assert_eq!(e.chars().count(), "http status: 400: ".len() + 200, "{e}");
        let e = download_blocking_within(&format!("{base}/b"), 1024, within).unwrap_err();
        assert_eq!(e, "http status: 400: ok \u{fffd}\u{fffd} end");
        // An expected status (a store's absent chunk) is routine: its answer isn't read.
        let e = download_blocking_omitting_within(&format!("{base}/c"), 1024, within, &[404]).unwrap_err();
        assert_eq!(e, "http status: 404");
        let e = download_blocking_omitting_within(&format!("{base}/d"), 1024, within, &[403]).unwrap_err();
        assert_eq!(e, "http status: 404: gone");
    }

    #[test]
    fn template_overflow_suffix_matches_dash_and_non_dot_boundaries() {
        let _turn = turn();
        *public_only().lock().unwrap() = PublicOnly::default();
        // Dash-prefixed and non-dot authority suffixes must remain Public after template overflow.
        restrict_to_public("https://{s}-tiles.example.net/{z}/{x}/{y}.png");
        restrict_to_public("http://{switch:127.,unused}0.0.1/{z}/{x}/{y}.png");
        for i in 0..=MAX_PUBLIC_TEMPLATES {
            restrict_to_public(&format!("https://{{s}}.t{i}.example.org/{{z}}/{{x}}/{{y}}.png"));
        }
        assert_eq!(ceiling_for("https://a-tiles.example.net/0/0/0.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://127.0.0.1/0/0/0.png"), crate::address::Reach::Public);
        // Bounded suffix probing still matches stored suffixes behind a very long authority prefix
        // and leaves unrelated long authorities Local.
        let long_prefix = "a".repeat(4096);
        assert_eq!(ceiling_for(&format!("https://{long_prefix}-tiles.example.net/0/0/0.png")), crate::address::Reach::Public);
        assert_eq!(ceiling_for(&format!("https://{long_prefix}.unrelated.example.invalid/0/0/0.png")), crate::address::Reach::Local);
        *public_only().lock().unwrap() = PublicOnly::default();
    }

    #[test]
    fn overflow_exact_preserves_precedence_over_named_template_and_is_idempotent() {
        let _turn = turn();
        *public_only().lock().unwrap() = PublicOnly::default();
        assert!(!take_public_only_spilled(), "clean run reports no spill");
        assert_eq!(take_named_templates_dropped(), 0, "clean run reports no dropped named templates");
        // Restrict a concrete URL, spill exact into overflow_exact, then allow_named a broader template.
        let concrete = "http://127.0.0.1/0/0/0.png";
        assert!(record_public(concrete));
        for i in 1..=MAX_PUBLIC_ONLY {
            let _ = record_public(&format!("http://127.0.0.1/0/0/{i}.png"));
        }
        assert!(take_public_only_spilled(), "spilling exact into Bloom must report once");
        assert!(!take_public_only_spilled(), "spill notice fires only once");
        allow_named("http://127.0.0.1/{z}/{x}/{y}.png");
        // Overflowed concrete restriction must remain Public even after broader named template allowance.
        assert_eq!(ceiling_for(concrete), crate::address::Reach::Public);
        // Re-recording the overflowed concrete URL must be idempotent.
        assert!(!record_public(concrete));
        // Exceeding MAX_NAMED_LOCAL must report dropped named templates (1 prior + MAX_NAMED_LOCAL + 1 = 2 dropped).
        for i in 0..=MAX_NAMED_LOCAL {
            allow_named(&format!("http://127.0.0.1/t{i}/{{z}}/{{x}}/{{y}}.png"));
        }
        assert_eq!(take_named_templates_dropped(), 2);
        assert_eq!(take_named_templates_dropped(), 0);
        // Clean concrete allow_named calls below MAX_NAMED_LOCAL report no dropped addresses;
        // exceeding MAX_NAMED_LOCAL reports each evicted concrete allowance.
        assert_eq!(take_named_local_dropped(), 0, "clean run reports no dropped named addresses");
        *public_only().lock().unwrap() = PublicOnly::default();
        for i in 0..MAX_NAMED_LOCAL {
            allow_named(&format!("http://127.0.0.1/exact-{i}.tif"));
        }
        assert_eq!(take_named_local_dropped(), 0, "at limit reports no dropped named addresses");
        allow_named("http://127.0.0.1/exact-overflow-1.tif");
        allow_named("http://127.0.0.1/exact-overflow-2.tif");
        assert_eq!(take_named_local_dropped(), 2);
        assert_eq!(take_named_local_dropped(), 0);
        *public_only().lock().unwrap() = PublicOnly::default();
    }

    #[test]
    fn later_public_template_overrides_broader_named_template_and_overflow_template_rerecord_is_idempotent() {
        let _turn = turn();
        *public_only().lock().unwrap() = PublicOnly::default();
        allow_named("http://127.0.0.1/{z}/{x}/{y}.png");
        restrict_to_public("http://127.0.0.1/0/{x}/{y}.png");
        assert_eq!(ceiling_for("http://127.0.0.1/0/1/2.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://127.0.0.1/5/1/2.png"), crate::address::Reach::Local);
        // Flush unrelated public templates into overflow and ensure re-recording them is idempotent.
        for i in 0..=MAX_PUBLIC_TEMPLATES {
            let _ = record_public(&format!("https://t{i}.example.org/{{z}}/{{x}}/{{y}}.png"));
        }
        assert!(!record_public("https://t0.example.org/{z}/{x}/{y}.png"));
        assert_eq!(ceiling_for("http://127.0.0.1/0/1/2.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://127.0.0.1/5/1/2.png"), crate::address::Reach::Local);
        *public_only().lock().unwrap() = PublicOnly::default();
    }

    #[test]
    fn unrelated_same_scheme_wildcard_restrictions_do_not_saturate_past_named_lan_template() {
        let _turn = turn();
        *public_only().lock().unwrap() = PublicOnly::default();
        allow_named("http://192.168.1.5/{z}/{x}/{y}.png");
        allow_named("http://{s}.lan.local/{z}/{x}/{y}.png");
        for i in 0..=(MAX_PUBLIC_TEMPLATES + 8) {
            restrict_to_public(&format!("http://{{s}}.t{i}.example.org/{{z}}/{{x}}/{{y}}.png"));
        }
        assert!(!take_public_only_full(), "unrelated wildcard templates must spill instead of saturating");
        assert_eq!(ceiling_for("http://192.168.1.5/1/2/3.png"), crate::address::Reach::Local);
        assert_eq!(ceiling_for("http://a.lan.local/1/2/3.png"), crate::address::Reach::Local);
        assert_eq!(ceiling_for("http://a.t0.example.org/1/2/3.png"), crate::address::Reach::Public);
        assert_eq!(ceiling_for("http://unseen.example.invalid/1/2/3.png"), crate::address::Reach::Local);
        *public_only().lock().unwrap() = PublicOnly::default();
    }

    #[test]
    fn template_in_overflow_respects_suffix_max_len_even_on_bloom_collision() {
        // Simulate a Bloom filter with every bit set so any contains_parts call collides.
        let p = PublicOnly {
            overflow_suffixes: Some(Box::new(Bloom { bits: [u64::MAX; 2048], set_bits: 2048 * 64 })),
            overflow_suffix_max_len: ".short.io".len(),
            ..PublicOnly::default()
        };
        let short_tpl = PublicTemplate::parse("https://{s}.short.io/{z}/{x}/{y}.png").unwrap();
        let long_tpl = PublicTemplate::parse("https://{s}.much-longer.example.net/{z}/{x}/{y}.png").unwrap();
        assert!(p.template_in_overflow(&short_tpl));
        assert!(
            !p.template_in_overflow(&long_tpl),
            "a suffix longer than overflow_suffix_max_len must not be skipped on a Bloom false positive"
        );
    }

    #[test]
    fn archive_epoch_floor_reclaim_clears_stale_pending_slots() {
        let _turn = turn();
        clear();
        let unrelated = "https://example.test/unrelated-pending-tile.png";
        let initial_epoch = archive_epoch(unrelated);
        {
            let mut c = lock();
            c.slots.insert(
                unrelated.to_string(),
                Slot {
                    entry: Entry::Pending,
                    ceiling: crate::address::Reach::Public,
                    other: None,
                    used: 1,
                    asked: Instant::now(),
                    epoch: initial_epoch,
                },
            );
        }
        for i in 0..=(MAX_ARCHIVE_EPOCHS + 8) {
            reload_archive(&format!("https://example.test/reloaded-{i}.pmtiles"));
        }
        assert!(
            !lock().slots.contains_key(unrelated),
            "advancing archive-epoch floor must clear stale Pending slots for untracked resources"
        );
        clear();
    }
}
