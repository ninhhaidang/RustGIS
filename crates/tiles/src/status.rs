//! Per-layer fetch status, non-blocking and cleared on recovery (#4086).
//!
//! Tracks when visible tiles of a tile layer fail with non-routine errors (HTTP 400, 401, 403,
//! 5xx, transport refusal, or a style/TileJSON resolution failure) and none load, without setting
//! `TileLayer.error`, so the layer keeps drawing and retrying. Any visible tile reaching
//! `State::Ready`, or a pass with nothing pending and nothing failed (such as routine 404/410
//! tile absences only or no visible tiles), clears the entry immediately; pending-only frames
//! leave it untouched.

use std::collections::HashMap;
use std::collections::hash_map::Entry as MapEntry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::source::Spec;
use crate::template::TileId;

/// The most failing layer specs retained, matching `source::MAX_RESOLVED`.
pub(crate) const MAX_STATUS: usize = 64;

/// Fast-path flag so healthy renders and `map.tiles` queries avoid taking the mutex.
static HAS_ERRORS: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    url: String,
    message: String,
    order: u64,
}

#[derive(Default)]
struct Table {
    entries: HashMap<String, Entry>,
    next_order: u64,
}

fn table() -> &'static Mutex<Table> {
    static T: OnceLock<Mutex<Table>> = OnceLock::new();
    T.get_or_init(Mutex::default)
}

thread_local! {
    /// How many [`OffView`] guards this thread holds.
    static OFF_VIEW: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// While held, draws on this thread leave the shared fetch status as it is: for renders of
/// something other than the map's own view (an Assistant picture of another region, a layout's
/// map frames), whose tiles failing or loading says nothing of what the map shows. Taken with
/// [`off_view`]; nests, and ends when dropped.
#[must_use = "the status is left alone only while the guard is held"]
pub struct OffView(());

/// Leaves the shared fetch status alone for this thread's draws until the guard is dropped.
pub fn off_view() -> OffView {
    OFF_VIEW.with(|n| n.set(n.get().saturating_add(1)));
    OffView(())
}

impl Drop for OffView {
    fn drop(&mut self) {
        OFF_VIEW.with(|n| n.set(n.get().saturating_sub(1)));
    }
}

/// One layer's status found so far in a frame drawn in parts ([`Frame`]).
struct Part {
    key: String,
    spec: Spec,
    outcome: FetchOutcome,
}

thread_local! {
    /// The layers the frame under way on this thread has drawn so far, while a [`Frame`] is held.
    static PARTS: std::cell::RefCell<Option<Vec<Part>>> = const { std::cell::RefCell::new(None) };
}

/// While held, a frame drawn in parts on this thread (a tilted view's bands) keeps what each part
/// finds of a layer's tiles; dropped, it records them together, so a part none of the layer falls
/// in, or whose tiles all came, doesn't clear another part's failure, nor the order they are drawn
/// in decide it. Taken with [`frame`]; one taken inside another belongs to it.
#[must_use = "the parts are recorded together only while it is held"]
pub struct Frame {
    outer: bool,
}

/// Records the parts of this thread's frame together, when the guard is dropped.
pub fn frame() -> Frame {
    let outer = PARTS.with(|p| {
        let mut p = p.borrow_mut();
        let outer = p.is_none();
        if outer {
            *p = Some(Vec::new());
        }
        outer
    });
    Frame { outer }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if !self.outer {
            return;
        }
        let parts = PARTS.with(|p| p.borrow_mut().take()).unwrap_or_default();
        for Part { spec, outcome, .. } in parts {
            record_outcome(&spec, &outcome);
        }
    }
}

/// Keeps `outcome` for the frame's end when one drawn in parts is under way: false when none is, or
/// for a draw that isn't to be recorded ([`off_view`]).
fn kept_for_frame(spec: &Spec, outcome: &FetchOutcome) -> bool {
    if !recording() {
        return false;
    }
    PARTS.with(|p| {
        let mut p = p.borrow_mut();
        let Some(parts) = p.as_mut() else { return false };
        let key = spec.status_key();
        match parts.iter_mut().find(|part| part.key == key) {
            Some(part) => part.outcome.merge(outcome.clone()),
            None => parts.push(Part { key, spec: spec.clone(), outcome: outcome.clone() }),
        }
        true
    })
}

/// Whether this thread's draws record the fetch status (no [`OffView`] held).
fn recording() -> bool {
    OFF_VIEW.with(|n| n.get() == 0)
}

/// State of a single visible tile evaluated for fetch status (#4086).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileState {
    Absent,
    Failed,
    Pending,
    Ready,
}

impl TileState {
    fn priority(self) -> u8 {
        match self {
            Self::Absent => 0,
            Self::Failed => 1,
            Self::Pending => 2,
            Self::Ready => 3,
        }
    }
}

/// Counts of visible tiles evaluated for a layer in one draw pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchOutcome {
    /// Visible tiles that answered `State::Ready`.
    pub ready: usize,
    /// Visible tiles still in flight or dropped (`cache::DROPPED`) awaiting another draw.
    pub pending: usize,
    /// Visible tiles that failed with a non-routine error (not 404/410, not `DROPPED`).
    pub failed: usize,
    /// Visible tiles that answered with a routine absence (HTTP 404 or 410).
    pub absent: usize,
    /// First non-routine failure text observed among visible tiles.
    pub first_error: Option<String>,
    /// Tiles already counted by `(source id, tile id)` so revisiting the same source across
    /// passes (`Pass::Labels` after `Pass::Shapes`) counts each visible tile once while distinct
    /// sources add up.
    seen: HashMap<(String, TileId), TileState>,
}

impl FetchOutcome {
    fn bump(&mut self, state: TileState, n: usize) {
        match state {
            TileState::Ready => self.ready = self.ready.saturating_add(n),
            TileState::Pending => self.pending = self.pending.saturating_add(n),
            TileState::Failed => self.failed = self.failed.saturating_add(n),
            TileState::Absent => self.absent = self.absent.saturating_add(n),
        }
    }

    fn unbump(&mut self, state: TileState) {
        match state {
            TileState::Ready => self.ready = self.ready.saturating_sub(1),
            TileState::Pending => self.pending = self.pending.saturating_sub(1),
            TileState::Failed => self.failed = self.failed.saturating_sub(1),
            TileState::Absent => self.absent = self.absent.saturating_sub(1),
        }
    }

    fn insert_seen(&mut self, key: (String, TileId), state: TileState) {
        match self.seen.entry(key) {
            MapEntry::Vacant(v) => {
                v.insert(state);
                self.bump(state, 1);
            }
            MapEntry::Occupied(mut o) => {
                let prev = *o.get();
                if state.priority() > prev.priority() {
                    o.insert(state);
                    self.unbump(prev);
                    self.bump(state, 1);
                }
            }
        }
    }

    /// Records one visible tile for `source` at `tile`, deduplicating by `(source, tile)`.
    pub(crate) fn record_tile(&mut self, source: &str, tile: TileId, state: TileState, error: Option<&str>) {
        if state == TileState::Failed
            && self.first_error.is_none()
            && let Some(e) = error
        {
            self.first_error = Some(e.to_string());
        }
        self.insert_seen((source.to_string(), tile), state);
    }

    /// Records one visible picture by its address, which another part of the frame may draw too
    /// (the bands of a tilted view overlap): counted once. `sparse`: a server without some tiles is
    /// routine (a WMTS past its coverage), as it isn't for a WMS, which draws any area. The address
    /// alone tells pictures apart, so the tile it is noted under is only a placeholder.
    pub fn record_picture(&mut self, url: &str, state: &crate::cache::State, sparse: bool) {
        let (state, error) = match state {
            crate::cache::State::Ready(_) => (TileState::Ready, None),
            crate::cache::State::Pending => (TileState::Pending, None),
            crate::cache::State::Failed(e) if e == crate::cache::DROPPED => (TileState::Pending, None),
            crate::cache::State::Failed(e) if sparse && crate::warp::missing(e) => (TileState::Absent, None),
            crate::cache::State::Failed(e) => (TileState::Failed, Some(e.as_str())),
        };
        self.record_tile(url, TileId { z: 0, x: 0, y: 0 }, state, error);
    }

    /// Combines visible-tile counts from another source or pass of the same layer.
    /// Tiles tracked by `(source, tile)` are deduplicated so revisiting the same source in a
    /// second pass (`Pass::Labels` after `Pass::Shapes`) counts each tile once while distinct
    /// sources add up.
    pub fn merge(&mut self, other: Self) {
        if self.first_error.is_none() {
            self.first_error = other.first_error;
        }
        let (mut sr, mut sp, mut sf, mut sa) = (0usize, 0usize, 0usize, 0usize);
        for state in other.seen.values() {
            match state {
                TileState::Ready => sr += 1,
                TileState::Pending => sp += 1,
                TileState::Failed => sf += 1,
                TileState::Absent => sa += 1,
            }
        }
        self.ready = self.ready.saturating_add(other.ready.saturating_sub(sr));
        self.pending = self.pending.saturating_add(other.pending.saturating_sub(sp));
        self.failed = self.failed.saturating_add(other.failed.saturating_sub(sf));
        self.absent = self.absent.saturating_add(other.absent.saturating_sub(sa));
        for (key, state) in other.seen {
            self.insert_seen(key, state);
        }
    }
}

/// The current non-blocking fetch error recorded for `spec`, if no recent visible tile loaded and
/// non-routine failures occurred.
pub fn fetch_error(spec: &Spec) -> Option<String> {
    if !HAS_ERRORS.load(Ordering::Acquire) {
        return None;
    }
    table().lock().unwrap_or_else(|e| e.into_inner()).entries.get(&spec.status_key()).map(|e| e.message.clone())
}

/// Clears any recorded fetch error for `spec` once a tile (or source with no tiles) loads.
pub fn record_ready(spec: &Spec) {
    if kept_for_frame(spec, &FetchOutcome { ready: 1, ..FetchOutcome::default() }) {
        return;
    }
    clear_entry(spec);
}

fn clear_entry(spec: &Spec) {
    if !HAS_ERRORS.load(Ordering::Acquire) || !recording() {
        return;
    }
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    t.entries.remove(&spec.status_key());
    if t.entries.is_empty() {
        HAS_ERRORS.store(false, Ordering::Release);
    }
}

/// Records a style, TileJSON, or archive-header resolution failure for `spec`.
pub fn record_source_failed(spec: &Spec, reason: &str) {
    put(spec, format!("the source failed: {reason}"));
}

/// Records that visible tiles of `spec` failed with a non-routine error.
/// When `absent == 0`, every tile in view failed; when `absent > 0`, routine 404/410 absences
/// accompanied the failures and the message reports `failed` of `failed + absent`.
pub fn record_tiles_failed(spec: &Spec, reason: &str, failed: usize, absent: usize) {
    let message = if absent == 0 {
        let unit = if failed == 1 { "tile" } else { "tiles" };
        format!("every tile in view failed: {reason} ({failed} {unit})")
    } else {
        let total = failed.saturating_add(absent);
        format!("{failed} of {total} tiles in view failed: {reason}")
    };
    put(spec, message);
}

/// Updates `spec`'s fetch status from one draw pass's visible-tile counts:
/// - Any `Ready` visible tile, or a pass with nothing pending and nothing failed (routine
///   404/410 absences only or no visible tiles), clears the entry.
/// - Otherwise, when nothing is pending and non-routine failures occurred, records the failure.
/// - Pending-only frames change nothing.
/// - While a frame is drawn in parts ([`frame`]), the parts' counts are taken together at its end.
pub fn record_outcome(spec: &Spec, outcome: &FetchOutcome) {
    if kept_for_frame(spec, outcome) {
        return;
    }
    if outcome.ready > 0 || (outcome.pending == 0 && outcome.failed == 0) {
        clear_entry(spec);
    } else if outcome.pending == 0
        && outcome.failed > 0
        && let Some(reason) = outcome.first_error.as_deref()
    {
        record_tiles_failed(spec, reason, outcome.failed, outcome.absent);
    }
}

fn put(spec: &Spec, message: String) {
    if !recording() {
        return;
    }
    let key = spec.status_key();
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    let order = t.next_order;
    t.next_order = t.next_order.wrapping_add(1);
    if let Some(existing) = t.entries.get_mut(&key) {
        existing.url.clone_from(&spec.url);
        existing.message = message;
        existing.order = order;
    } else {
        if t.entries.len() >= MAX_STATUS
            && let Some(oldest_key) = t.entries.iter().min_by_key(|(_, e)| e.order).map(|(k, _)| k.clone())
        {
            t.entries.remove(&oldest_key);
        }
        t.entries.insert(key, Entry { url: spec.url.clone(), message, order });
    }
    HAS_ERRORS.store(true, Ordering::Release);
}

/// Clears all recorded fetch errors (with `cache::clear`).
pub(crate) fn clear() {
    if !HAS_ERRORS.load(Ordering::Acquire) {
        return;
    }
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    t.entries.clear();
    HAS_ERRORS.store(false, Ordering::Release);
}

/// Drops entries whose layer URL does not satisfy `keep` (with `cache::forget` / `reload_archive`).
pub(crate) fn retain_urls(keep: impl Fn(&str) -> bool) {
    if !HAS_ERRORS.load(Ordering::Acquire) {
        return;
    }
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    t.entries.retain(|_, entry| keep(&entry.url));
    if t.entries.is_empty() {
        HAS_ERRORS.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Kind;

    fn spec(url: &str) -> Spec {
        Spec {
            kind: Kind::Raster,
            url: url.into(),
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: 19,
            tile_size: 256,
            tms: false,
            attribution: String::new(),
            layers: Vec::new(),
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            nearest: false,
        }
    }

    #[test]
    fn records_clears_caps_and_resets_with_cache() {
        let _turn = crate::cache::turn();
        crate::cache::clear();

        let a = spec("https://status-a.example/{z}/{x}/{y}.png");
        let b = spec("https://status-b.example/{z}/{x}/{y}.png");
        assert_eq!(fetch_error(&a), None);

        // Pending-only draw leaves status untouched.
        record_outcome(&a, &FetchOutcome { pending: 4, ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a), None);

        // Routine 404/410-only draw leaves status untouched.
        record_outcome(&a, &FetchOutcome { absent: 20, ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a), None);

        // Non-routine failure of every tile in view is recorded with plain wording.
        record_outcome(&a, &FetchOutcome { failed: 9, first_error: Some("http status: 400".into()), ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a).as_deref(), Some("every tile in view failed: http status: 400 (9 tiles)"));

        // Mixed 400 + routine 404 must not claim "every tile" failed.
        record_outcome(
            &a,
            &FetchOutcome { failed: 9, absent: 20, first_error: Some("http status: 400".into()), ..FetchOutcome::default() },
        );
        assert_eq!(fetch_error(&a).as_deref(), Some("9 of 29 tiles in view failed: http status: 400"));

        // Pending-only draw while failing preserves the recorded error.
        record_outcome(&a, &FetchOutcome { pending: 2, ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a).as_deref(), Some("9 of 29 tiles in view failed: http status: 400"));

        // Singular count uses "tile" when all visible tiles failed.
        record_outcome(&a, &FetchOutcome { failed: 1, first_error: Some("http status: 500".into()), ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a).as_deref(), Some("every tile in view failed: http status: 500 (1 tile)"));

        // Partial success (any Ready visible tile) clears immediately.
        record_outcome(&a, &FetchOutcome { ready: 1, failed: 3, first_error: Some("http status: 400".into()), ..FetchOutcome::default() });
        assert_eq!(fetch_error(&a), None);

        // Source resolution failure uses "the source failed: …" and clears on record_ready.
        record_source_failed(&a, "http status: 403");
        assert_eq!(fetch_error(&a).as_deref(), Some("the source failed: http status: 403"));
        record_ready(&a);
        assert_eq!(fetch_error(&a), None);

        // `cache::forget` drops only that URL's entry; `cache::clear` drops all.
        record_tiles_failed(&a, "http status: 400", 4, 0);
        record_tiles_failed(&b, "http status: 502", 2, 0);
        crate::cache::forget(&a.url);
        assert_eq!(fetch_error(&a), None);
        assert_eq!(fetch_error(&b).as_deref(), Some("every tile in view failed: http status: 502 (2 tiles)"));
        crate::cache::clear();
        assert_eq!(fetch_error(&b), None);

        // Table stays bounded at MAX_STATUS by evicting only the oldest entry, keeping the other 63.
        for i in 0..=MAX_STATUS {
            let s = spec(&format!("https://cap-{i}.example/{{z}}/{{x}}/{{y}}.png"));
            record_tiles_failed(&s, "http status: 400", 2, 0);
        }
        let oldest = spec("https://cap-0.example/{z}/{x}/{y}.png");
        assert_eq!(fetch_error(&oldest), None, "oldest entry evicted when past MAX_STATUS");
        for i in 1..=MAX_STATUS {
            let kept = spec(&format!("https://cap-{i}.example/{{z}}/{{x}}/{{y}}.png"));
            assert!(fetch_error(&kept).is_some(), "entry {i} should survive single-entry eviction");
        }
        assert_eq!(table().lock().unwrap().entries.len(), MAX_STATUS);

        crate::cache::clear();
    }

    #[test]
    fn forget_clears_cog_status_with_look_fragment() {
        let _turn = crate::cache::turn();
        crate::cache::clear();

        let cog = Spec { kind: Kind::Cog, ..spec("https://cog-status.example/a.tif#cube=1") };
        let other = Spec { kind: Kind::Cog, ..spec("https://cog-status.example/b.tif#cube=1") };
        record_tiles_failed(&cog, "http status: 403", 3, 0);
        record_tiles_failed(&other, "http status: 403", 2, 0);
        assert!(fetch_error(&cog).is_some());

        crate::cache::forget("https://cog-status.example/a.tif#cube=1");
        assert_eq!(fetch_error(&cog), None, "forgetting COG URL with look clears its status");
        assert!(fetch_error(&other).is_some(), "unrelated COG stays recorded");

        crate::cache::clear();
    }

    #[test]
    fn display_only_spec_changes_keep_status() {
        let _turn = crate::cache::turn();
        crate::cache::clear();

        let base = spec("https://nearest-status.example/{z}/{x}/{y}.png");
        record_tiles_failed(&base, "http status: 400", 4, 0);

        let nearest = Spec { nearest: true, ..base.clone() };
        assert_eq!(
            fetch_error(&nearest).as_deref(),
            Some("every tile in view failed: http status: 400 (4 tiles)"),
            "changing only resampling must keep fetchError"
        );

        let restyled = Spec {
            attribution: "© Example".into(),
            layers: vec!["roads".into()],
            style_layers: "[{\"id\":\"r\"}]".into(),
            hidden_layers: vec!["pois".into()],
            ..nearest.clone()
        };
        assert_eq!(fetch_error(&restyled), fetch_error(&base));

        // Changing a field that alters what is fetched uses a distinct status key.
        let tms = Spec { tms: true, ..base };
        assert_eq!(fetch_error(&tms), None);

        crate::cache::clear();
    }

    #[test]
    fn outcome_deduplicates_by_source_and_tile_id() {
        let _turn = crate::cache::turn();
        crate::cache::clear();

        let s = spec("https://dedup-status.example/style.json");
        let tile = TileId { z: 2, x: 1, y: 1 };

        // Two distinct sources (e.g. fills + labels) each failing one visible tile add up to 2.
        let mut fills = FetchOutcome::default();
        fills.record_tile("fills", tile, TileState::Failed, Some("http status: 400"));
        let mut labels = FetchOutcome::default();
        labels.record_tile("labels", tile, TileState::Failed, Some("http status: 500"));
        fills.merge(labels);
        assert_eq!(fills.failed, 2);
        record_outcome(&s, &fills);
        assert_eq!(fetch_error(&s).as_deref(), Some("every tile in view failed: http status: 400 (2 tiles)"));

        // Revisiting the same source and tile id in a second pass counts that tile only once.
        let mut pass1 = FetchOutcome::default();
        pass1.record_tile("shared", tile, TileState::Failed, Some("http status: 400"));
        let mut pass2 = FetchOutcome::default();
        pass2.record_tile("shared", tile, TileState::Failed, Some("http status: 400"));
        pass1.merge(pass2);
        assert_eq!(pass1.failed, 1);
        record_outcome(&s, &pass1);
        assert_eq!(fetch_error(&s).as_deref(), Some("every tile in view failed: http status: 400 (1 tile)"));

        crate::cache::clear();
    }

    #[test]
    fn absence_only_pass_clears_stale_failure_while_pending_preserves_it() {
        let _turn = crate::cache::turn();
        crate::cache::clear();

        let s = spec("https://stale-clear.example/{z}/{x}/{y}.png");
        record_outcome(&s, &FetchOutcome { failed: 4, first_error: Some("http status: 400".into()), ..FetchOutcome::default() });
        assert_eq!(fetch_error(&s).as_deref(), Some("every tile in view failed: http status: 400 (4 tiles)"));

        // Pending-only pass while failing keeps the recorded failure.
        record_outcome(&s, &FetchOutcome { pending: 3, ..FetchOutcome::default() });
        assert_eq!(fetch_error(&s).as_deref(), Some("every tile in view failed: http status: 400 (4 tiles)"));

        // Routine 404/410 absence-only pass clears the stale failure.
        record_outcome(&s, &FetchOutcome { absent: 4, ..FetchOutcome::default() });
        assert_eq!(fetch_error(&s), None);

        // Pass with no visible tiles (nothing pending, nothing failed) also clears a stale failure.
        record_outcome(&s, &FetchOutcome { failed: 2, first_error: Some("http status: 400".into()), ..FetchOutcome::default() });
        assert!(fetch_error(&s).is_some());
        record_outcome(&s, &FetchOutcome::default());
        assert_eq!(fetch_error(&s), None);

        crate::cache::clear();
    }

    /// A frame drawn in parts records what they found together, whichever is drawn last.
    #[test]
    fn a_frame_drawn_in_parts_records_them_together() {
        let _turn = crate::cache::turn();
        crate::cache::clear();
        let s = spec("https://parts.example/{z}/{x}/{y}.png");
        let error = "http status: 500".to_string();
        let (failed, none) = (crate::cache::State::Failed(error), FetchOutcome::default());
        let mut one = FetchOutcome::default();
        one.record_picture("https://parts.example/1", &failed, true);
        for parts in [[&one, &none], [&none, &one], [&one, &one]] {
            {
                let _frame = frame();
                // One taken inside it is part of it.
                let _inner = frame();
                parts.iter().for_each(|part| record_outcome(&s, part));
                drop(_inner);
                assert_eq!(fetch_error(&s), None, "nothing is recorded before the frame ends");
            }
            // The picture two parts drew is counted once.
            assert_eq!(fetch_error(&s).as_deref(), Some("every tile in view failed: http status: 500 (1 tile)"));
            record_ready(&s);
            assert_eq!(fetch_error(&s), None);
        }
        // A picture of elsewhere drawn meanwhile leaves the status alone, as outside a frame.
        {
            let _frame = frame();
            let _elsewhere = off_view();
            record_outcome(&s, &one);
        }
        assert_eq!(fetch_error(&s), None);
        // A part whose tiles came clears it, and so does a frame none of the layer falls in.
        for last in [FetchOutcome { ready: 1, ..FetchOutcome::default() }, none.clone()] {
            record_outcome(&s, &one);
            let frame = frame();
            record_outcome(&s, &last);
            record_outcome(&s, &none);
            assert!(fetch_error(&s).is_some());
            drop(frame);
            assert_eq!(fetch_error(&s), None);
        }
        crate::cache::clear();
    }
}
