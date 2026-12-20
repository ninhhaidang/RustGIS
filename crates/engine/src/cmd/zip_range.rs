//! Add Data From URL of a zip with `"layer"`: only the members it picks are fetched, by range
//! (#5084), as `rustgis_data::zip_range` plans, and handed on as a zip of those members, which is
//! read as the whole archive would be. Where the server doesn't answer ranges, or the archive can't
//! be read by range, the whole archive is downloaded, as before.

use crate::render::rustgis_tiles::cache::{self, Done, FetchedDone, RANGE, TAIL, Validators};
use rustgis_data::zip_range::{self, AfterTail, Assembly, Directory, Part};

/// Fetches `url` (with a byte range's mark) within `max` octets, then calls its `FetchedDone`
/// with the answer and its validators.
pub(crate) type Get = std::sync::Arc<dyn Fn(&str, usize, FetchedDone) + Send + Sync>;
/// Downloads the whole archive, as before, then calls its `Done`.
pub(crate) type Whole = Box<dyn FnOnce(Done) + Send>;

/// The `"layer"` to fetch alone from the archive at `url`: one given, for an address of a `.zip`
/// not asked for by range itself, unless `"whole": true` asks for all of it.
pub(crate) fn wanted<'a>(url: &str, layer: Option<&'a str>, whole: bool) -> Option<&'a str> {
    let layer = layer.map(str::trim).filter(|l| !l.is_empty() && !whole)?;
    if cache::split_range(url).1.is_some() || cache::split_tail(url).1.is_some() {
        return None;
    }
    let plain = rustgis_data::s3_address::inner(crate::render::rustgis_tiles::logins::inner(url));
    let path = plain.split(['?', '#']).next().unwrap_or(plain).to_ascii_lowercase();
    path.ends_with(".zip").then_some(layer)
}

/// The octets `max` allows of `n`, or `None` past it.
fn within(n: u64, max: usize) -> Option<usize> {
    usize::try_from(n).ok().filter(|&n| n <= max)
}

/// How many of the archive's last octets are asked for within `max`.
fn tail_len(max: usize) -> usize {
    usize::try_from(zip_range::TAIL).unwrap_or(usize::MAX).min(max)
}

/// Whether an answer is of the file the first one was: the ETag both give, else the Last-Modified
/// both give, is the same. Where neither does, nothing tells it changed.
fn same_file(first: &Validators, now: &Validators) -> bool {
    if let (Some(a), Some(b)) = (&first.etag, &now.etag) {
        return a == b;
    }
    match (&first.last_modified, &now.last_modified) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// The archive's file name in its address, for what is said of it.
fn archive_name(url: &str) -> &str {
    let plain = rustgis_data::s3_address::inner(crate::render::rustgis_tiles::logins::inner(url));
    let path = plain.split(['?', '#']).next().unwrap_or(plain);
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or(path)
}

/// What a read by range of `fetched` of the archive's `members` leaves out, said once when its
/// layer is added; `None` when it leaves none.
fn left_out_note(url: &str, want: &str, members: usize, fetched: usize) -> Option<String> {
    let n = members.saturating_sub(fetched);
    let what = if n == 1 { "member" } else { "members" };
    (n > 0).then(|| format!("{n} {what} of {} not read: only the files of layer '{}' were fetched", archive_name(url), want.trim()))
}

/// Says what a read by range left out, as the whole archive's read says the members it doesn't
/// read: a loss of items (`dropped.feature`), which `--strict`, Python and MCP see.
pub(crate) fn say_left_out(s: &mut crate::Session, note: Option<String>) {
    if let Some(note) = note {
        s.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedFeature, note));
    }
}

/// What the app's reads by range left out, by address and layer, until the download is added
/// (`layer.addDownload` takes it): at most this many kept.
const LEFT_OUT_KEPT: usize = 64;

/// The app's reads by range that left members out: address, layer (lowercase), what to say.
static LEFT_OUT: std::sync::Mutex<Vec<(String, String, String)>> = std::sync::Mutex::new(Vec::new());

fn left_out_kept() -> std::sync::MutexGuard<'static, Vec<(String, String, String)>> {
    LEFT_OUT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Takes what the read of `layer` of the archive at `url` left out, to say it once.
pub(crate) fn take_left_out(url: &str, layer: Option<&str>) -> Option<String> {
    let want = layer?.trim().to_ascii_lowercase();
    let mut kept = left_out_kept();
    let at = kept.iter().position(|(u, w, _)| u == url && *w == want)?;
    Some(kept.remove(at).2)
}

/// Forgets what reads by range of the archive at `url` left out, of every layer: its whole
/// download leaves nothing out.
pub(crate) fn forget_left_out(url: &str) {
    left_out_kept().retain(|(u, _, _)| u != url);
}

/// Keeps `note` for the read of `want` of the archive at `url` (none: forgets an older one).
fn keep_left_out(url: &str, want: &str, note: Option<String>) {
    let want = want.trim().to_ascii_lowercase();
    let mut kept = left_out_kept();
    kept.retain(|(u, w, _)| !(u == url && *w == want));
    if let Some(note) = note {
        kept.push((url.to_string(), want, note));
        if kept.len() > LEFT_OUT_KEPT {
            kept.remove(0);
        }
    }
}

/// What a read by range carries from step to step.
struct Read {
    url: String,
    want: String,
    get: Get,
    whole: Whole,
    done: Done,
    /// The first answer's validators, which every later one must match.
    first: Validators,
}

impl Read {
    /// The whole archive, as before: where only it tells, a range isn't answered, or the file
    /// changed between answers. It says why if it fails.
    fn whole(self) {
        forget_left_out(&self.url);
        (self.whole)(self.done)
    }

    /// Asks for the octets `first..=last`, then `then` with them, or the whole archive when they
    /// don't come or come from another file.
    fn range(self, first: u64, last: u64, len: usize, then: impl FnOnce(Read, Vec<u8>) + Send + 'static) {
        let get = self.get.clone();
        let at = format!("{}{RANGE}{first}-{last}", self.url);
        get(
            &at,
            len,
            Box::new(move |r| match r {
                Ok(f) if same_file(&self.first, &f.validators) => then(self, f.bytes),
                _ => self.whole(),
            }),
        );
    }
}

/// Gives `done` a zip of the members of the archive at `url` that `want` picks, fetched with `get`
/// by range within `max` octets in all, or the whole archive (`whole`) where only it tells, a range
/// isn't answered or the file changed between answers. Each step follows the one before, off the
/// frame where `get` is; at most [`zip_range::MAX_PARTS`] members are asked for. What it leaves
/// out is kept for `layer.addDownload` to say ([`take_left_out`]).
pub(crate) fn fetch(url: String, want: String, max: usize, get: Get, whole: Whole, done: Done) {
    keep_left_out(&url, &want, None);
    let tail_at = format!("{url}{TAIL}{}", zip_range::TAIL);
    let asked = tail_len(max);
    let next = get.clone();
    get(
        &tail_at,
        asked,
        Box::new(move |r| {
            // No answer by range (or none at all): the whole archive, which says why if it fails.
            let Ok(cache::Fetched { bytes: tail, validators, .. }) = r else { return whole(done) };
            let read = Read { url, want, get: next, whole, done, first: validators };
            let left = max.saturating_sub(tail.len());
            match zip_range::after_tail(&tail, asked as u64) {
                AfterTail::Whole => (read.done)(Ok(tail)),
                AfterTail::Unsupported(_) => read.whole(),
                AfterTail::Directory(directory) => members(read, directory, left),
                AfterTail::Fetch { first, last, entries } => {
                    drop(tail);
                    let Some(len) = within(last - first + 1, left) else { return read.whole() };
                    read.range(first, last, len, move |read, bytes| match Directory::parse(bytes, first, entries) {
                        Ok(directory) => members(read, directory, left - len),
                        Err(_) => read.whole(),
                    });
                }
            }
        }),
    );
}

/// The members `read.want` picks of `directory`, fetched one after another.
fn members(read: Read, directory: Directory, left: usize) {
    let Some(parts) = directory.pick(&read.want) else { return read.whole() };
    // Past what is left, the whole archive is past it too: it says so as before.
    let need = parts.iter().map(Part::len).fold(0u64, u64::saturating_add);
    if within(need, left).is_none() {
        return read.whole();
    }
    let note = left_out_note(&read.url, &read.want, directory.members(), parts.len());
    let built = Assembly::new(&directory, &parts);
    record(read, directory, parts.into_iter(), built, note);
}

/// The next member's record, then the zip once all are in.
fn record(read: Read, directory: Directory, mut parts: std::vec::IntoIter<Part>, mut built: Assembly, note: Option<String>) {
    let Some(part) = parts.next() else {
        let zip = built.finish().map_err(str::to_string);
        if zip.is_ok() {
            keep_left_out(&read.url, &read.want, note);
        }
        return (read.done)(zip);
    };
    let len = usize::try_from(part.len()).unwrap_or(usize::MAX);
    read.range(part.first, part.last, len, move |read, bytes| match built.add(&directory, &part, bytes) {
        Ok(()) => record(read, directory, parts, built, note),
        // A record that isn't the one the directory says: the whole archive.
        Err(_) => read.whole(),
    });
}

/// What [`ranged`] read.
#[cfg(not(target_arch = "wasm32"))]
enum Ranged {
    /// The zip of the members picked, and what it leaves out, to say.
    Zip(Vec<u8>, Option<String>),
    /// Only the whole archive tells.
    Whole,
}

/// [`fetch`]'s steps waited for, one after another in a loop, each with `get`, Cancel looked at
/// and progress counted before each request: the zip of the members `want` picks, or
/// [`Ranged::Whole`]. An error is Cancel's.
#[cfg(not(target_arch = "wasm32"))]
fn ranged(url: &str, want: &str, max: usize, get: impl Fn(&str, usize) -> Result<cache::Fetched, String>) -> Result<Ranged, String> {
    let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
    check()?;
    let asked = tail_len(max);
    let Ok(cache::Fetched { bytes: tail, validators: first, .. }) = get(&format!("{url}{TAIL}{}", zip_range::TAIL), asked) else {
        return Ok(Ranged::Whole);
    };
    let mut left = max.saturating_sub(tail.len());
    let same = |f: cache::Fetched| same_file(&first, &f.validators).then_some(f.bytes);
    let directory = match zip_range::after_tail(&tail, asked as u64) {
        AfterTail::Whole => return Ok(Ranged::Zip(tail, None)),
        AfterTail::Unsupported(_) => return Ok(Ranged::Whole),
        AfterTail::Directory(directory) => directory,
        AfterTail::Fetch { first: at, last, entries } => {
            check()?;
            let Some(len) = within(last - at + 1, left) else { return Ok(Ranged::Whole) };
            let Some(bytes) = get(&format!("{url}{RANGE}{at}-{last}"), len).ok().and_then(same) else { return Ok(Ranged::Whole) };
            left -= len;
            let Ok(directory) = Directory::parse(bytes, at, entries) else { return Ok(Ranged::Whole) };
            directory
        }
    };
    drop(tail);
    let Some(parts) = directory.pick(want) else { return Ok(Ranged::Whole) };
    if within(parts.iter().map(Part::len).fold(0u64, u64::saturating_add), left).is_none() {
        return Ok(Ranged::Whole);
    }
    let mut built = Assembly::new(&directory, &parts);
    rustgis_data::progress::begin(parts.len());
    for part in &parts {
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        let len = usize::try_from(part.len()).unwrap_or(usize::MAX);
        let Some(bytes) = get(&format!("{url}{RANGE}{}-{}", part.first, part.last), len).ok().and_then(same) else {
            return Ok(Ranged::Whole);
        };
        if built.add(&directory, part, bytes).is_err() {
            return Ok(Ranged::Whole);
        }
    }
    Ok(match built.finish() {
        Ok(zip) => Ranged::Zip(zip, left_out_note(url, want, directory.members(), parts.len())),
        Err(_) => Ranged::Whole,
    })
}

/// [`fetch`] waited for, each step a blocking download within one time limit for them all: the
/// command's (`layer.addUrl` run by a script, the command line, Python, MCP or the Assistant).
/// `public`: reaching public addresses only. With the zip, what it leaves out, to say.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn fetch_blocking(url: &str, want: &str, public: bool) -> Result<(Vec<u8>, Option<String>), String> {
    use crate::render::rustgis_tiles::address::Reach;
    let ceiling = if public { Reach::Public } else { Reach::Local };
    let until = std::time::Instant::now() + cache::BLOCKING_TIMEOUT;
    let remaining = || until.saturating_duration_since(std::time::Instant::now());
    let timed_out = || cache::large_file_hint("timed out".into());
    let get = |u: &str, max: usize| match remaining() {
        w if w.is_zero() => Err(timed_out()),
        w => cache::download_blocking_with_origin_within(u, max, w, &[], ceiling),
    };
    if let Ranged::Zip(zip, note) = ranged(url, want, cache::MAX_DOWNLOAD, get)? {
        return Ok((zip, note));
    }
    // A Cancel asked for during the ranged read stops it here, not after a whole download.
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let w = remaining();
    if w.is_zero() {
        return Err(timed_out());
    }
    let whole = if public {
        cache::download_public_within(url, cache::MAX_DOWNLOAD, w)
    } else {
        cache::download_blocking_within(url, cache::MAX_DOWNLOAD, w)
    };
    whole.map(|bytes| (bytes, None)).map_err(cache::large_file_hint)
}
