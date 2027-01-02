//! What frames drew otherwise than their layers ask (Never silent): a dashed line drawn solid,
//! a line's marks left out past what a stroke draws, a fill left off a block diagram's walls,
//! ground with no height taken as 0 under a block, and, in an export's drawing, a layer drawn
//! from less than it needs (the map view says its own).
//!
//! The drawing code has no session to tell, and a frame comes many times a second, so a frame
//! keeps what it approximated on the thread drawing it, one notice per layer and kind (its key),
//! each once however many frames say it again ([`note`]): the first text a kind is noted with
//! stays, with the count it had then. Whoever draws for someone reads them: [`crate::shadows_said`]
//! gives them among its notices, which every export, page and preview the engine or the
//! interface draws goes through; [`crate::render_placed`] among its gaps; and the map view takes
//! what its frames said ([`take_keyed`]) after each frame it shows, saying each kind once a
//! project. A map view's frame drawn on a worker thread hands what it approximated over to the
//! map view's [`Relay`] for the map view to take with its own.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use rustgis_data::loss::{LossCode, Note};

/// The most individual notices a thread (or the relay) keeps unread. Past them, glyph losses
/// from further subjects share one extra notice, grid labels cut by the page keep their own one
/// notice, and other losses share one extra notice for each loss code (#4117), so a full store
/// still reports their loss codes.
const KEPT: usize = 64;
const EXTRA_GLYPHS: &str = "\0more-missing-glyphs";
/// The kind of the one notice of grid labels cut by the page ([`grid_labels_cut`]).
const GRID_LABELS_CUT: &str = "\0grid labels cut";
/// The kind of the one notice of layout elements drawn without their drop shadow
/// ([`element_shadow_left_out`]).
const ELEMENT_SHADOWS_LEFT_OUT: &str = "\0element shadows left out";
/// The key of the one notice of rasters whose rotation the globe leaves out ([`raster_not_turned`]).
const RASTERS_NOT_TURNED: &str = "\0rasters not turned";
/// The key of [`clock_in_utc`]'s loss: no layer's or text's can be it.
const CLOCK_IN_UTC: &str = "\0clock in UTC";
/// The time slider's dynamic text tokens left as written because no slider is on.
const TIME_SLIDER_OFF: &str = "\0time slider off";
/// A saved date format too long to expand for every time token.
const TIME_FORMAT_TOO_LONG: &str = "\0time format too long";
/// Time tokens in a layout that has no map frame.
const NO_TIME_FRAME: &str = "\0no time frame";
/// Starts the kind of the one notice of north arrows drawn from their SVG as a picture, one for
/// those a PDF or SVG records and one for those a page enlarges ([`north_svg_pictures`]).
const NORTH_SVG_PICTURES: &str = "\0north svg pictures\0";
/// Starts the key of the extra notice for the losses of one code past [`KEPT`] kinds; the code's
/// id follows.
const MORE_LOSSES: &str = "\0more-losses\0";

/// Whether `key` is that of a notice kept past the [`KEPT`] ones, after them.
fn is_summary(key: &str) -> bool {
    key == EXTRA_GLYPHS
        || key == GRID_LABELS_CUT
        || key == ELEMENT_SHADOWS_LEFT_OUT
        || key == RASTERS_NOT_TURNED
        || key.starts_with(NORTH_SVG_PICTURES)
        || key.starts_with(MORE_LOSSES)
}

/// One thing approximated: its kind (the layer and what), and what to say of it.
type Entry = (String, Detail);

#[derive(Clone, Debug)]
pub(crate) enum Detail {
    Text(String),
    /// A loss, with its code.
    Loss(LossCode, String),
    Glyphs {
        subject: String,
        missing: MissingGlyphs,
    },
    /// The map frames whose grid labels outside them run off the page, as each is named (#3847).
    GridLabelsCut(BTreeSet<String>),
    /// The layout elements drawn without their drop shadow, as each is named (#3458).
    ElementShadowsLeftOut(BTreeSet<String>),
    /// The raster layers drawn without their rotation on the globe, by name (#5183).
    RastersNotTurned(BTreeSet<String>),
    /// The north arrows drawn from their SVG as a picture, as each is named (#4308): `enlarged` for
    /// those a page enlarges, else those a PDF or SVG records.
    NorthSvgPictures {
        arrows: BTreeSet<String>,
        enlarged: bool,
    },
    /// Losses of `code` past [`KEPT`] kinds (#4117): the first one's text, and the kinds they are,
    /// at most [`KEPT`] of them (`more`: there were others).
    MoreLosses {
        code: LossCode,
        first: String,
        kinds: BTreeSet<String>,
        more: bool,
    },
}

impl Detail {
    fn into_note(self) -> Note {
        match self {
            Self::Text(text) => Note::plain(text),
            Self::Loss(code, text) => Note::loss(code, text),
            Self::GridLabelsCut(frames) => {
                let named = frames.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
                let more = frames.len().saturating_sub(10);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                Note::loss(
                    LossCode::DroppedOffPage,
                    format!(
                        "grid labels of {} map frame(s) run off the page, so they are cut off: {named}{more}; moving a frame in from the page's edge would show them",
                        frames.len()
                    ),
                )
            }
            Self::RastersNotTurned(layers) => {
                let named = layers.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
                let more = layers.len().saturating_sub(10);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                Note::loss(
                    LossCode::ApproximatedRasterTurn,
                    format!(
                        "the rotation of {} raster layer(s) isn't drawn on the globe: {named}{more}; switch to a flat map to see them turned",
                        layers.len()
                    ),
                )
            }
            Self::ElementShadowsLeftOut(elements) => {
                let named = elements.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
                let more = elements.len().saturating_sub(10);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                Note::loss(
                    LossCode::DroppedEffect,
                    format!(
                        "the drop shadows of {} layout element(s) aren't drawn, as there isn't memory for the pictures they are cast with: {named}{more}; a smaller export or view may draw them",
                        elements.len()
                    ),
                )
            }
            Self::NorthSvgPictures { arrows, enlarged } => {
                let named = arrows.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
                let more = arrows.len().saturating_sub(10);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                let how = if enlarged {
                    "a picture this page enlarges, so each is softer than the built-in arrow".to_string()
                } else {
                    format!(
                        "a picture of {} to {} pixels on its longer side, not vectors: a large arrow in a high-resolution print is softer than the built-in one",
                        crate::picture::SVG_SIDE as u32,
                        crate::picture::MARKER_SIDE
                    )
                };
                Note::loss(LossCode::ApproximatedNorthSvg, format!("{} north-arrow SVG(s) are drawn as {how}: {named}{more}", arrows.len()))
            }
            Self::MoreLosses { code, first, kinds, more } => {
                // (`more` with no kind left: those held were all said apart by the store it merged into.)
                let count = if more { format!("at least {}", kinds.len().max(1)) } else { kinds.len().to_string() };
                Note::loss(
                    code,
                    format!(
                        "{count} more kind(s) of {} loss in the map's frames weren't kept to be said apart; the first: {first}",
                        code.spec().id
                    ),
                )
            }
            Self::Glyphs { subject, missing } => {
                let sample = missing.chars.iter().take(8).map(|c| format!("U+{:04X}", u32::from(*c))).collect::<Vec<_>>().join(", ");
                let count = if missing.more { format!("at least {}", missing.chars.len()) } else { missing.chars.len().to_string() };
                let skipped = if missing.label_left_out { "Label text was left out. " } else { "" };
                Note::loss(
                    LossCode::DroppedGlyph,
                    format!(
                        "{subject}: {skipped}{count} distinct characters couldn't be drawn because their glyphs aren't available in the current fonts ({sample}). {}",
                        LossCode::DroppedGlyph.spec().action,
                    ),
                )
            }
        }
    }
}

/// Distinct omitted characters, bounded even when a layer contains many scripts.
#[derive(Clone, Debug, Default)]
pub(crate) struct MissingGlyphs {
    chars: BTreeSet<char>,
    more: bool,
    label_left_out: bool,
}

impl MissingGlyphs {
    fn add(&mut self, chars: impl IntoIterator<Item = char>) {
        for c in chars {
            if self.chars.len() < 256 {
                self.chars.insert(c);
            } else if !self.chars.contains(&c) {
                self.more = true;
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.add(other.chars);
        self.more |= other.more;
        self.label_left_out |= other.label_left_out;
    }
}

thread_local! {
    /// What frames drawn on this thread approximated, each kind once, since [`take`].
    static SAID: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static EVENTS: Cell<u64> = const { Cell::new(0) };
    /// The map layer a frame on this thread is drawing ([`layer`]), by name.
    static LAYER: RefCell<Option<String>> = const { RefCell::new(None) };
    /// How many dashed lines of [`LAYER`] were drawn solid ([`dashes_drawn_solid`]).
    static SOLID_DASHES: Cell<u32> = const { Cell::new(0) };
    /// How many lines of [`LAYER`] had marks left out past what a stroke draws ([`marks_capped`]).
    static CAPPED_MARKS: Cell<u32> = const { Cell::new(0) };
    /// Distinct glyphs omitted while drawing. `None` while a layout probe draws.
    static MISSING_GLYPHS: RefCell<Option<MissingGlyphs>> = const { RefCell::new(Some(MissingGlyphs {
        chars: BTreeSet::new(), more: false, label_left_out: false,
    })) };
    /// The layout element responsible for text drawn outside a map layer.
    static ELEMENT: RefCell<Option<String>> = const { RefCell::new(None) };
    /// How many points of each layer (by name) a frame left out of the obstacles for labels, since
    /// they were last said ([`obstacles_left_out`]).
    static OBSTACLES_LEFT: RefCell<std::collections::BTreeMap<String, usize>> = const { RefCell::new(std::collections::BTreeMap::new()) };
    /// Whether a selected feature's highlight is being drawn ([`Highlighting`]): its redraws of a
    /// line already drawn aren't counted again.
    static HIGHLIGHTING: Cell<bool> = const { Cell::new(false) };
    /// Within one line drawn in several passes ([`OneLine`]): whether a pass has counted it drawn
    /// solid already. `None` outside one.
    static ONE_LINE: Cell<Option<bool>> = const { Cell::new(None) };
    /// How many kinds [`SAID`] turned away, full ([`KEPT`]): said when it is taken.
    static TURNED_AWAY: Cell<usize> = const { Cell::new(0) };
}

/// What the drawing thread had counted before a frame that might need to be redrawn.
pub(crate) struct Checkpoint {
    said: Vec<Entry>,
    layer: Option<String>,
    solid_dashes: u32,
    capped_marks: u32,
    missing_glyphs: Option<MissingGlyphs>,
    element: Option<String>,
    obstacles_left: std::collections::BTreeMap<String, usize>,
    highlighting: bool,
    turned_away: usize,
}

impl Checkpoint {
    /// Copies the counters and notes without flushing pending counts into the notices.
    pub(crate) fn capture() -> Self {
        Self {
            said: SAID.with_borrow(Clone::clone),
            layer: LAYER.with_borrow(Clone::clone),
            solid_dashes: SOLID_DASHES.get(),
            capped_marks: CAPPED_MARKS.get(),
            missing_glyphs: MISSING_GLYPHS.with_borrow(Clone::clone),
            element: ELEMENT.with_borrow(Clone::clone),
            obstacles_left: OBSTACLES_LEFT.with_borrow(Clone::clone),
            highlighting: HIGHLIGHTING.get(),
            turned_away: TURNED_AWAY.get(),
        }
    }

    /// Discards the abandoned frame's approximations and restores the earlier drawing state.
    pub(crate) fn restore(self) {
        SAID.set(self.said);
        LAYER.set(self.layer);
        SOLID_DASHES.set(self.solid_dashes);
        CAPPED_MARKS.set(self.capped_marks);
        MISSING_GLYPHS.set(self.missing_glyphs);
        ELEMENT.set(self.element);
        OBSTACLES_LEFT.set(self.obstacles_left);
        HIGHLIGHTING.set(self.highlighting);
        TURNED_AWAY.set(self.turned_away);
    }
}

/// Where a worker drawing frames for the map view hands what they approximated ([`Relay::hand_over`]),
/// for the map view to take with its own ([`take_keyed`]): each kind once, and the number of kinds
/// turned away as it was full. Shared by the map view and its workers; the map view replaces it
/// when it opens another project, so what its old frames hand over goes nowhere.
#[derive(Clone, Default)]
pub struct Relay(std::sync::Arc<std::sync::Mutex<(Vec<Entry>, usize)>>);

impl Relay {
    /// Hands what frames drawn on this thread approximated over (see [`Relay`]): called by the
    /// worker thread that drew them. The kinds turned away carry over as a count.
    pub fn hand_over(&self) {
        let (mine, n) = keep();
        if mine.is_empty() && n == 0 {
            return;
        }
        if let Ok(mut relayed) = self.0.lock() {
            let mut turned = n;
            for e in mine {
                if !add(&mut relayed.0, e) {
                    turned = turned.saturating_add(1);
                }
            }
            relayed.1 = relayed.1.saturating_add(turned);
        }
    }

    /// What was handed over, and forgets it.
    fn take(&self) -> (Vec<Entry>, usize) {
        self.0.lock().map(|mut r| std::mem::take(&mut *r)).unwrap_or_default()
    }
}

/// Adds or merges an entry. Past [`KEPT`] kinds, glyph losses share a coded summary at the end
/// of `to`, grid labels cut by the page and layout elements' drop shadows left out keep their own
/// coded notices there, and other losses share one coded summary for each loss code (#4117);
/// entries without a loss are turned away (returns `false`).
fn add(to: &mut Vec<Entry>, mut entry: Entry) -> bool {
    EVENTS.set(EVENTS.get().wrapping_add(1));
    // Another store's summary counts only the kinds this one doesn't say apart already.
    if let Detail::MoreLosses { kinds, more, .. } = &mut entry.1 {
        kinds.retain(|kind| !to.iter().any(|(key, _)| key == kind));
        if kinds.is_empty() && !*more {
            return true;
        }
    }
    if let Some((_, detail)) = to.iter_mut().find(|(k, _)| *k == entry.0) {
        match (detail, entry.1) {
            (Detail::Glyphs { missing, .. }, Detail::Glyphs { missing: other, .. }) => missing.merge(other),
            (Detail::GridLabelsCut(frames), Detail::GridLabelsCut(other)) => frames.extend(other),
            (Detail::ElementShadowsLeftOut(elements), Detail::ElementShadowsLeftOut(other)) => elements.extend(other),
            (Detail::RastersNotTurned(layers), Detail::RastersNotTurned(other)) => layers.extend(other),
            (Detail::NorthSvgPictures { arrows, .. }, Detail::NorthSvgPictures { arrows: other, .. }) => arrows.extend(other),
            (Detail::MoreLosses { kinds, more, .. }, Detail::MoreLosses { kinds: other, more: other_more, .. }) => {
                *more |= other_more;
                for kind in other {
                    add_kind(kinds, more, kind);
                }
            }
            _ => {}
        }
        return true;
    }
    let kept = to.iter().take_while(|(key, _)| !is_summary(key)).count();
    if kept < KEPT && !is_summary(&entry.0) {
        to.insert(kept, entry);
        return true;
    }
    let (key, detail) = entry;
    match detail {
        Detail::Glyphs { missing, .. } => {
            if let Some((_, Detail::Glyphs { missing: total, .. })) = to.iter_mut().find(|(key, _)| key == EXTRA_GLYPHS) {
                total.merge(missing);
            } else {
                to.push((EXTRA_GLYPHS.to_string(), Detail::Glyphs { subject: "Additional drawing text".to_string(), missing }));
            }
        }
        // Another store's summary, of a code this one has none of yet, or the one notice of grid
        // labels cut, of elements' shadows left out or of rasters not turned, which names every one
        // already.
        Detail::MoreLosses { .. }
        | Detail::GridLabelsCut(_)
        | Detail::ElementShadowsLeftOut(_)
        | Detail::RastersNotTurned(_)
        | Detail::NorthSvgPictures { .. } => {
            to.push((key, detail));
        }
        Detail::Loss(code, text) => more_losses(to, key, code, text),
        Detail::Text(_) => return false,
    }
    true
}

/// Counts the loss of kind `key`, said `text`, in the summary of its `code` at the end of `to`,
/// starting it with `text` if there is none yet.
fn more_losses(to: &mut Vec<Entry>, key: String, code: LossCode, text: String) {
    let summary = format!("{MORE_LOSSES}{}", code.spec().id);
    if let Some((_, Detail::MoreLosses { kinds, more, .. })) = to.iter_mut().find(|(k, _)| *k == summary) {
        add_kind(kinds, more, key);
    } else {
        to.push((summary, Detail::MoreLosses { code, first: text, kinds: BTreeSet::from([key]), more: false }));
    }
}

/// Counts kind `key` in a summary's `kinds`, once, holding at most [`KEPT`] of them (`more` past).
fn add_kind(kinds: &mut BTreeSet<String>, more: &mut bool, key: String) {
    if kinds.len() < KEPT {
        kinds.insert(key);
    } else if !kinds.contains(&key) {
        *more = true;
    }
}

/// What to say of `n` kinds turned away, as one more entry of its own.
fn turned_away(n: usize) -> Entry {
    ("\0more".to_string(), Detail::Text(format!("{n} more kind(s) of approximation in the map's frames weren't kept to be said")))
}

/// Keeps `text` under kind `key`, unless this thread keeps that kind already; past [`KEPT`] kinds,
/// it is counted as turned away instead, and the count said when they are taken ([`note_loss`]
/// keeps a loss in its code's summary instead).
pub(crate) fn note(key: String, text: String) {
    if !SAID.with(|s| add(&mut s.borrow_mut(), (key, Detail::Text(text)))) {
        turn_away(1);
    }
}

/// [`note`], for a loss: said with its `code`. Past [`KEPT`] kinds, it is counted in the one
/// notice for the losses of its code past them (#4117), not turned away.
pub(crate) fn note_loss(key: String, code: LossCode, text: String) {
    if !SAID.with(|s| add(&mut s.borrow_mut(), (key, Detail::Loss(code, text)))) {
        turn_away(1);
    }
}

/// Notes the map frame `named` as drawn with grid labels outside it cut by the page: one loss for
/// every such frame, counting them (#3847).
pub(crate) fn grid_labels_cut(named: String) {
    let entry = (GRID_LABELS_CUT.to_string(), Detail::GridLabelsCut(BTreeSet::from([named])));
    if !SAID.with(|s| add(&mut s.borrow_mut(), entry)) {
        turn_away(1);
    }
}

/// Notes layout element `named` as drawn without its drop shadow, as the pictures it is cast with
/// couldn't be allocated: one loss for every such element, counting them (#3458).
pub(crate) fn element_shadow_left_out(named: String) {
    let entry = (ELEMENT_SHADOWS_LEFT_OUT.to_string(), Detail::ElementShadowsLeftOut(BTreeSet::from([named])));
    if !SAID.with(|s| add(&mut s.borrow_mut(), entry)) {
        turn_away(1);
    }
}

/// Notes `{date}` and `{time}` in `text` as printing UTC when the computer's time zone can't be
/// read ([`rustgis_map::graphics::zone_unread`]): one loss, however many texts hold them (#4362).
pub(crate) fn clock_in_utc(text: &str) {
    if !(text.contains("{date}") || text.contains("{time}")) {
        return;
    }
    #[cfg(test)]
    let unread = ZONE_UNREAD.with(Cell::get).unwrap_or_else(rustgis_map::graphics::zone_unread);
    #[cfg(not(test))]
    let unread = rustgis_map::graphics::zone_unread();
    if unread {
        let text = "{date} and {time} print the time in UTC: the computer's time zone can't be read".to_string();
        note_loss(CLOCK_IN_UTC.to_string(), LossCode::AssumedTimeZone, text);
    }
}

/// Why this map did not supply labels for its time tokens.
pub(crate) fn missing_time_labels(text: &str, slider_on: bool) {
    if slider_on {
        let limit = rustgis_map::time::MAX_FORMAT_CHARS;
        time_slider_unavailable(text, TIME_FORMAT_TOO_LONG, &format!("the time slider's date format exceeds {limit} characters"));
    } else {
        time_slider_unavailable(text, TIME_SLIDER_OFF, "the time slider is off");
    }
}

/// Notes time slider tokens in a layout with no map frame to read from.
pub(crate) fn no_map_time_slider(text: &str) {
    time_slider_unavailable(text, NO_TIME_FRAME, "the layout has no map frame with a time slider");
}

fn time_slider_unavailable(text: &str, key: &str, why: &str) {
    if !rustgis_map::graphics::has_time_tokens(text) {
        return;
    }
    // With no value to substitute, the text stays literal, like a missing layer statistic.
    note(key.to_string(), format!("{why}, so {{timeStart}}, {{timeEnd}} and {{timeExtent}} stay as written"));
}

#[cfg(test)]
thread_local! {
    /// Whether the computer's time zone can't be read ([`clock_in_utc`]), set for a test.
    pub(crate) static ZONE_UNREAD: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Notes the north arrow `named` as drawn from its SVG as a picture, `enlarged` by the page or
/// recorded as one by a PDF or SVG: one loss for every such arrow of each, counting them (#4308).
pub(crate) fn north_svg_picture(named: String, enlarged: bool) {
    let key = format!("{NORTH_SVG_PICTURES}{enlarged}");
    let entry = (key, Detail::NorthSvgPictures { arrows: BTreeSet::from([named]), enlarged });
    if !SAID.with(|s| add(&mut s.borrow_mut(), entry)) {
        turn_away(1);
    }
}

/// Counts `n` more kinds this thread turned away.
fn turn_away(n: usize) {
    TURNED_AWAY.with(|c| c.set(c.get().saturating_add(n)));
}

/// What frames drawn on this thread approximated since the last call, each kind once (and how
/// many kinds were turned away, as one more notice), and forgets it.
pub(crate) fn take() -> Vec<Note> {
    let (entries, n) = keep();
    entries.into_iter().chain((n > 0).then(|| turned_away(n))).map(|(_, detail)| detail.into_note()).collect()
}

/// What frames drawn on this thread approximated so far, with their kinds, and how many kinds were
/// turned away; forgotten here, for [`restore`] or to say. Lines drawn solid, or with marks left
/// out, outside any layer since the last layer ended are noted first ([`flush_stray_lines`]), as
/// no later layer call may come to say them.
pub(crate) fn keep() -> (Vec<Entry>, usize) {
    flush_missing_glyphs();
    flush_stray_lines();
    flush_obstacles_left();
    (SAID.with(|s| std::mem::take(&mut *s.borrow_mut())), TURNED_AWAY.with(|c| c.replace(0)))
}

/// [`take`] with each notice's kind, and what workers handed over to `relays` ([`Relay`]), the
/// kinds turned away by all said in one more notice: for the map view, which says each kind once
/// a project.
pub(crate) fn take_keyed(relays: &[&Relay]) -> Vec<(String, Note)> {
    let (mut out, mut n) = keep();
    for relay in relays {
        let (entries, m) = relay.take();
        for e in entries {
            if !add(&mut out, e) {
                n = n.saturating_add(1);
            }
        }
        n = n.saturating_add(m);
    }
    if n > 0 {
        out.push(turned_away(n));
    }
    out.into_iter().map(|(key, detail)| (key, detail.into_note())).collect()
}

/// Puts what [`keep`] took back in front of what frames said since: what a caller took to read on
/// its own ([`crate::render_placed`]) leaves the rest, and the count turned away, for whoever
/// reads after it.
pub(crate) fn restore((kept, n): (Vec<Entry>, usize)) {
    let (since, m) = keep();
    let mut turned = n.saturating_add(m);
    SAID.with(|s| {
        let mut s = s.borrow_mut();
        for e in kept.into_iter().chain(since) {
            if !add(&mut s, e) {
                turned = turned.saturating_add(1);
            }
        }
    });
    turn_away(turned);
}

/// Starts drawing the map layer `name` (`None`: between layers): what the layer before it
/// approximated (see [`dashes_drawn_solid`]) is noted under its name.
pub(crate) fn layer(name: Option<&str>) {
    flush_missing_glyphs();
    let solid = SOLID_DASHES.with(|c| c.replace(0));
    let capped = CAPPED_MARKS.with(|c| c.replace(0));
    LAYER.with(|l| {
        let mut l = l.borrow_mut();
        if solid > 0 {
            match l.as_deref() {
                Some(was) => note(format!("{was}\0dashes"), solid_dashes_text(was, solid)),
                // Counted outside any layer (a legend's swatch, say): said on its own.
                None => note_stray_dashes(solid),
            }
        }
        if capped > 0 {
            note_capped_marks(l.as_deref(), capped);
        }
        match name {
            Some(n) if l.as_deref() != Some(n) => *l = Some(n.to_string()),
            Some(_) => {}
            None => *l = None,
        }
    });
}

/// Attributes nested drawing to its own layer, restoring the caller's layer on exit.
/// Both transitions flush pending counts before their owning name changes.
pub(crate) struct NamedLayer(Option<String>);

impl NamedLayer {
    pub(crate) fn new(name: &str) -> Self {
        let previous = LAYER.with(|l| l.borrow().clone());
        layer(Some(name));
        Self(previous)
    }
}

impl Drop for NamedLayer {
    fn drop(&mut self) {
        layer(self.0.as_deref());
    }
}

/// Notes `n` lines drawn solid outside any layer (a legend's swatch, say). Its key ends where no
/// layer's (`{layer}\0dashes`) can, whatever the layer is named, an empty name included.
fn note_stray_dashes(n: u32) {
    note("\0dashes\0outside".to_string(), solid_dashes_text("Lines outside any layer", n));
}

/// Notes lines drawn solid, or with marks left out, outside any layer since the last layer
/// ended: whoever reads ([`keep`]) reads them too, though no later [`layer`] call would say them.
/// A layer still being drawn keeps its counts for [`layer`] to say.
fn flush_stray_lines() {
    if LAYER.with(|l| l.borrow().is_none()) {
        let n = SOLID_DASHES.with(|c| c.replace(0));
        if n > 0 {
            note_stray_dashes(n);
        }
        let n = CAPPED_MARKS.with(|c| c.replace(0));
        if n > 0 {
            note_capped_marks(None, n);
        }
    }
}

/// Formats a [`LossCode::DroppedGlyph`] notice for `subject` with the same wording and
/// 256-character cap as renderer-recorded glyph notices, or `None` if `chars` is empty (#4992).
pub fn missing_glyphs_note(subject: &str, chars: impl IntoIterator<Item = char>) -> Option<Note> {
    let mut missing = MissingGlyphs::default();
    missing.add(chars);
    if missing.chars.is_empty() {
        return None;
    }
    Some(Detail::Glyphs { subject: subject.to_string(), missing }.into_note())
}

/// Counts distinct unavailable glyphs actually omitted from text or replaced by a marker's
/// fallback shape. Deduplication also prevents halos and repeated painting from inflating counts.
pub(crate) fn missing_glyphs(chars: impl IntoIterator<Item = char>) {
    MISSING_GLYPHS.with(|pending| {
        if let Some(missing) = pending.borrow_mut().as_mut() {
            missing.add(chars);
        }
    });
}

/// Records that unsupported text was filtered before tile placement, without counting duplicate
/// copies of the same label from adjacent tiles.
pub(crate) fn missing_label_line() {
    MISSING_GLYPHS.with(|pending| {
        if let Some(missing) = pending.borrow_mut().as_mut() {
            missing.label_left_out = true;
        }
    });
}

/// Suspends glyph collection for trial drawings, saving the caller's pending characters.
pub(crate) struct IgnoreMissingGlyphs(Option<MissingGlyphs>);

impl IgnoreMissingGlyphs {
    pub(crate) fn start() -> Self {
        Self(MISSING_GLYPHS.with(|pending| pending.replace(None)))
    }
}

impl Drop for IgnoreMissingGlyphs {
    fn drop(&mut self) {
        MISSING_GLYPHS.with(|pending| pending.replace(self.0.take()));
    }
}

/// Attributes text outside nested map layers to the layout element actually drawn.
pub(crate) struct GlyphElement(Option<String>);

impl GlyphElement {
    pub(crate) fn new(layout: &rustgis_map::layout::Layout, element: &rustgis_map::layout::Element) -> Self {
        flush_missing_glyphs();
        let name = if element.name.trim().is_empty() { element.kind.code() } else { &element.name };
        let subject = format!("Layout {:?}, {name} ({})", layout.name, element.id);
        Self(ELEMENT.with(|e| e.replace(Some(subject))))
    }
}

impl Drop for GlyphElement {
    fn drop(&mut self) {
        flush_missing_glyphs();
        ELEMENT.with(|e| e.replace(self.0.take()));
    }
}

/// Records characters under the layer or element that drew them. Later runs of the same layer's
/// labels, or later pages with the same element, add distinct characters to the same notice.
fn flush_missing_glyphs() {
    let Some(missing) = MISSING_GLYPHS.with(|pending| pending.borrow_mut().as_mut().map(std::mem::take)) else {
        return;
    };
    if missing.chars.is_empty() {
        return;
    }
    let layer = LAYER.with(|l| l.borrow().clone());
    let element = ELEMENT.with(|e| e.borrow().clone());
    let (key, subject) = match (layer, element) {
        (Some(name), _) => (format!("\0layer\0{name}\0missing-glyphs"), name),
        (None, Some(element)) => (format!("\0element\0{element}\0missing-glyphs"), element),
        (None, None) => ("\0missing-glyphs".to_string(), "Text outside any layer".to_string()),
    };
    if !SAID.with(|s| add(&mut s.borrow_mut(), (key, Detail::Glyphs { subject, missing }))) {
        turn_away(1);
    }
}

/// Forgets the layer being drawn and what it approximated so far, unsaid: a frame stopped
/// part-way (an error, a cancel) leaves it for no one ([`LayerScope`]).
fn discard() {
    MISSING_GLYPHS.with(|pending| {
        if let Some(missing) = pending.borrow_mut().as_mut() {
            *missing = MissingGlyphs::default();
        }
    });
    SOLID_DASHES.with(|c| c.set(0));
    CAPPED_MARKS.with(|c| c.set(0));
    LAYER.with(|l| *l.borrow_mut() = None);
}

/// Held while a frame draws its layers: a frame that returns part-way leaves nothing of the layer
/// it was drawing for the next frame on this thread to say. A frame drawn to the end has said it
/// already ([`layer`] with `None`).
pub(crate) struct LayerScope;

impl Drop for LayerScope {
    fn drop(&mut self) {
        discard();
    }
}

/// A dashed line of the layer being drawn ([`layer`]) is drawn solid: a round of its pattern is
/// under a pixel, or it would cut the line into too many dashes. Called once for a line however
/// many of its strokes are dashed, and not for a selected line's highlight ([`Highlighting`]),
/// which draws the line again: the notice counts lines, not drawing passes.
pub(crate) fn dashes_drawn_solid() {
    if HIGHLIGHTING.with(Cell::get) {
        return;
    }
    // A pass of a line another pass has counted already.
    if ONE_LINE.with(|o| o.replace(o.get().map(|_| true))) == Some(true) {
        return;
    }
    SOLID_DASHES.with(|c| c.set(c.get().saturating_add(1)));
}

/// Held while one line is drawn in several passes, at scales that may differ: a layout shape's
/// outline for its soft shadow and for itself (#3458). Drawn solid in any of them, it is counted
/// once ([`dashes_drawn_solid`]).
pub(crate) struct OneLine(Option<bool>);

impl OneLine {
    pub(crate) fn start() -> Self {
        Self(ONE_LINE.with(|o| o.replace(Some(false))))
    }
}

impl Drop for OneLine {
    fn drop(&mut self) {
        let was = self.0;
        ONE_LINE.with(|o| o.set(was));
    }
}

/// Held while a selected feature's highlight is drawn (its halo and its strokes again over the
/// line already drawn): what those passes draw solid isn't counted again.
pub(crate) struct Highlighting(bool);

impl Highlighting {
    pub(crate) fn start() -> Self {
        Self(HIGHLIGHTING.with(|h| h.replace(true)))
    }
}

impl Drop for Highlighting {
    fn drop(&mut self) {
        let was = self.0;
        HIGHLIGHTING.with(|h| h.set(was));
    }
}

/// What [`dashes_drawn_solid`] says of layer `name`, `n` of whose lines were drawn solid.
fn solid_dashes_text(name: &str, n: u32) -> String {
    let max = crate::MAX_DASHES as u64;
    format!(
        "{name}: {n} dashed line(s) drawn solid, as a round of the dash pattern was under a pixel at the scale drawn, or a line would take more than {},{:03} dashes",
        max / 1000,
        max % 1000
    )
}

/// A line of the layer being drawn ([`layer`]) had marks left out, past what a stroke draws on a
/// line ([`crate::line_markers::MAX_MARKS`]): on the map, or past its edge for its drop shadow or
/// outer glow.
/// Its callers call it once for a line however many of its strokes, or of its symbol levels, left
/// marks out, and not for a selected line's highlight, which draws the line again: the notice
/// counts lines. A line of a layer wholly transparent is counted only when selected, as only its
/// highlight shows its marks.
pub(crate) fn marks_capped() {
    CAPPED_MARKS.with(|c| c.set(c.get().saturating_add(1)));
}

/// Monotonic count of approximation notices and obstacle-limit omissions recorded on this thread,
/// so per-layer picture caching can skip caching a layer that emitted any notice (including notices
/// that merged into an existing entry).
pub(crate) fn event_count() -> u64 {
    EVENTS.get()
}

/// Whether a line of the layer being drawn had marks left out ([`marks_capped`]), not said yet:
/// for a frame not to keep the layer so, as a frame drawn from it wouldn't say it.
pub(crate) fn marks_capped_in_layer() -> bool {
    CAPPED_MARKS.with(Cell::get) > 0
}

/// Notes `n` lines of layer `name` with marks left out ([`marks_capped`]); outside any layer
/// (`None`, a legend's swatch, say), under a key no layer's (`{layer}\0marks`) can be.
fn note_capped_marks(name: Option<&str>, n: u32) {
    let (key, name) = match name {
        Some(name) => (format!("{name}\0marks"), name),
        None => ("\0marks\0outside".to_string(), "Lines outside any layer"),
    };
    let max = crate::line_markers::MAX_MARKS;
    note(
        key,
        format!(
            "{name}: {n} line(s) have more marks or arrows than are drawn, as a stroke draws at most {},{:03} of them on a line (fewer arrows along huge curves), those past the map's edge for a drop shadow or outer glow included; zooming in, or a longer interval between marks placed at an interval, may draw them all",
            max / 1000,
            max % 1000
        ),
    );
}

/// Layer `name`'s rock hachures (#5195) are seeded `drawn` mm apart, not the `asked`: the view
/// would have held more seeds than one frame tries.
pub(crate) fn hachures_widened(name: &str, asked: f64, drawn: f64) {
    // To a hundredth: 1.2 mm three times over isn't 3.5999999999999996 mm.
    let drawn = (drawn * 100.0).round() / 100.0;
    let text = format!(
        "{name}: its rock hachures are seeded {drawn} mm apart, not {asked} mm, as a layer tries at most {} seeds a drawing; draw a smaller map frame or page, or use wider spacing",
        crate::raster::MAX_SEEDS
    );
    note_loss(format!("{name} hachures spacing"), LossCode::ApproximatedRockHachures, text);
}

/// Layer `name`'s raster is drawn without its rotation (`raster.rotation`), as the globe draws it:
/// one loss for every such layer, counting them (#5183).
pub(crate) fn raster_not_turned(name: &str) {
    let entry = (RASTERS_NOT_TURNED.to_string(), Detail::RastersNotTurned(BTreeSet::from([name.to_string()])));
    if !SAID.with(|s| add(&mut s.borrow_mut(), entry)) {
        turn_away(1);
    }
}

/// Layer `name`'s rock hachures (#5195) aren't drawn, as its raster is read in place.
pub(crate) fn hachures_left_out(name: &str) {
    let text = format!("{name}: its rock hachures aren't drawn on a raster read in place; open the file whole to draw them");
    note_loss(format!("{name} hachures left out"), LossCode::DroppedRockHachures, text);
}

/// Layer `name`'s rock hachures (#5195) aren't drawn, as the row buffer couldn't be allocated.
pub(crate) fn hachures_out_of_memory(name: &str) {
    let text = format!("{name}: its rock hachures weren't drawn, as there isn't memory for them; draw a smaller map frame or page");
    note_loss(format!("{name} hachures memory"), LossCode::DroppedRockHachures, text);
}

/// Layer `name`'s rock hachures (#5195) are part of its picture in a PDF or SVG, under its mask or
/// tone curve.
pub(crate) fn hachures_in_picture(name: &str) {
    let text = format!(
        "{name}: its rock hachures are part of the layer's picture, not vectors, as it has a mask or a tone curve, or memory ran short"
    );
    note_loss(format!("{name} hachures picture"), LossCode::ApproximatedRockHachures, text);
}

/// Layer `name`'s drop shadow or outer glow (#3734), `what` ([`crate::shadow::Beneath::what`]),
/// wasn't drawn: the pictures it is cast with couldn't be allocated. Said as a dropped effect
/// (#4109), as are [`heat_shadow_short`] and [`shadow_not_stood_up`].
pub(crate) fn shadow_left_out(name: &str, what: &str) {
    let (isnt, it_is) = if what.contains(" and ") { ("aren't", "they are") } else { ("isn't", "it is") };
    note_loss(
        format!("{name} shadow"),
        LossCode::DroppedEffect,
        format!(
            "{name}: its {what} {isnt} drawn, as there isn't memory for the pictures {it_is} cast with; a smaller export or view may draw it"
        ),
    );
}

/// Layer `name`'s heat map casts no drop shadow or outer glow (#3734), `what`, from its heat just
/// past the map's edge: the grid over the pad round the map couldn't be held, and a point's heat
/// reaches the pad.
pub(crate) fn heat_shadow_short(name: &str, what: &str) {
    note_loss(
        format!("{name} shadow heat"),
        LossCode::DroppedEffect,
        format!(
            "{name}: its heat just past the map's edge casts no {what}, as there isn't memory for it; a smaller export or view may draw it"
        ),
    );
}

/// Layer `name`'s extrusions, stood up in a tilted view apart from its flat drawing, cast none of
/// its drop shadow or outer glow (#3734), `what`.
pub(crate) fn shadow_not_stood_up(name: &str, what: &str) {
    note_loss(
        format!("{name} shadow tilted"),
        LossCode::DroppedEffect,
        format!("{name}: its extrusions cast no {what} in a tilted view; the flat map draws it"),
    );
}

/// Layer `name` stands its polygons up, sorted from back to front as one picture, so its features
/// don't blend with each other (#2521).
pub(crate) fn extruded_unblended(name: &str) {
    note_loss(
        format!("{name} extruded blend"),
        LossCode::DroppedEffect,
        format!("{name}: its extruded features cover one another, without its feature blend"),
    );
}

/// Layer `name`'s legend rows leave out its drop shadow or outer glow (#3734), `what`: the
/// pictures they are cast with under a swatch couldn't be allocated. Said as a dropped effect
/// (#4109), as the map's [`shadow_left_out`] is.
pub(crate) fn legend_shadow_left_out(name: &str, what: &str) {
    let isnt = if what.contains(" and ") { "aren't" } else { "isn't" };
    note_loss(
        format!(" legend shadow {name}"),
        LossCode::DroppedEffect,
        format!("{name}: its {what} {isnt} drawn in its legend rows, as there isn't memory for the pictures cast under their swatches"),
    );
}

/// Layout picture `named` (its layout, name and id), cut to a shape (#5200), isn't drawn: the
/// picture it is recorded in, no larger than the page, couldn't be allocated.
pub(crate) fn cut_picture_left_out(named: &str) {
    note_loss(
        format!("\0cut picture\0{named}"),
        LossCode::DroppedPicture,
        format!("{named}: its picture, cut to its shape, isn't drawn, as there isn't memory for it; a smaller export may draw it"),
    );
}

/// Layer `name`'s legend swatch isn't drawn (#4127): the picture it is composited in couldn't be
/// allocated.
pub(crate) fn legend_swatch_left_out(name: &str) {
    note_loss(
        format!("\0legend swatch\0{name}"),
        LossCode::DroppedLegendSwatch,
        format!("{name}: its legend swatch isn't drawn, as there isn't memory for its picture"),
    );
}

/// A legend left out what it gives some classes (#5196), each how many: the end of a text
/// longer than a text draws, the code of a row with no box to write it in, a code its patch has no
/// room for, the details of sizes drawn one inside another, and the `classLabels` text of those that
/// also have a title.
pub(crate) fn legend_details_left_out([texts, no_box, cramped, nested, labels]: [usize; 5]) {
    let legend = ELEMENT.with_borrow(Clone::clone).map_or_else(String::new, |e| format!("{e}: "));
    let mut left = Vec::new();
    if texts > 0 {
        left.push(format!(
            "the text of {texts} class(es) is cut at its 200th line: a wider wrapWidth or fewer line breaks of its own shorten it"
        ));
    }
    if no_box > 0 {
        left.push(format!("the code of {no_box} class(es) isn't drawn, as a line or point row has no box to write it in"));
    }
    if cramped > 0 {
        left.push(format!(
            "the code of {cramped} class(es) isn't drawn, as its patch has no room for it: a larger one (patchWidth, patchHeight) or a shorter code gives it some"
        ));
    }
    if nested > 0 {
        left.push(format!("the classDetails of {nested} class(es) aren't drawn, as their sizes are drawn one inside another"));
    }
    if labels > 0 {
        left.push(format!("the classLabels text of {labels} class(es) isn't drawn, as each has a title in classDetails"));
    }
    note_loss(format!("\0legend details left out\0{legend}"), LossCode::DroppedLegendDetail, format!("{legend}{}", left.join("; ")));
}

/// A map frame's graticule step of `asked` degrees was too fine for the frame, which it would have
/// taken more than `most` lines to cover, so it was drawn at `drawn` (#4068). One notice for each
/// layout frame and way (the step, and a step `across` of its own), named as the element drawing
/// it, with the first step it was said for.
pub(crate) fn grid_step_widened(asked: f64, drawn: f64, most: usize, across: bool) {
    // (Whole degrees, or up to four decimals: a step is at least 0.001°.)
    let degrees = |d: f64| format!("{d:.4}").trim_end_matches('0').trim_end_matches('.').to_string();
    let frame = ELEMENT.with_borrow(Clone::clone);
    note_loss(
        format!("\0graticule step widened {across} {}", frame.as_deref().unwrap_or_default()),
        LossCode::ChangedGridStep,
        format!(
            "{}a graticule's step {}of {}° is too fine for its map frame (it would take more than about {most} lines), so it was drawn at {}°; a larger step, or a smaller frame, keeps the step asked",
            frame.map_or_else(String::new, |f| format!("{f}: ")),
            if across { "across " } else { "" },
            degrees(asked),
            degrees(drawn)
        ),
    );
}

/// A measured grid's step (`asked`, in its system's units, metres for UTM and MGRS) was drawn at
/// `drawn`, being too fine for its frame: more than `most` lines. One notice for each frame and way
/// (the step `across`, its Y step, has its own), named as the element drawing it.
pub(crate) fn measured_step_widened(asked: f64, drawn: f64, most: usize, across: bool) {
    let units = |d: f64| format!("{d:.3}").trim_end_matches('0').trim_end_matches('.').to_string();
    let frame = ELEMENT.with_borrow(Clone::clone);
    note_loss(
        format!("\0measured step{} widened {}", if across { " across" } else { "" }, frame.as_deref().unwrap_or_default()),
        LossCode::ChangedGridStep,
        format!(
            "{}a measured grid's step{} of {} is too fine for its map frame (at that step, the frame's longer side would take more than {most} lines), so it was drawn at {}; a larger step, or a smaller frame, keeps the step asked",
            frame.map_or_else(String::new, |f| format!("{f}: ")),
            if across { " across" } else { "" },
            units(asked),
            units(drawn)
        ),
    );
}

/// A map frame shaped by a layer's polygons (#3457) was drawn as its rectangle, for `why`. One
/// notice for each layout frame, named as the element drawing it.
pub(crate) fn frame_shape_unmet(why: &str) {
    let frame = ELEMENT.with_borrow(Clone::clone);
    note_loss(
        format!("\0frame shape unmet {}", frame.as_deref().unwrap_or_default()),
        LossCode::ChangedFrameShape,
        format!(
            "{}the map frame is drawn as its rectangle, not shaped by the layer's polygons: {why}",
            frame.map_or_else(String::new, |f| format!("{f}: "))
        ),
    );
}

/// A map frame shaped by a layer's polygons (#3457) was cut to their outline with some of them
/// thinned away, `lost` saying what. One notice for each layout frame, named as the element
/// drawing it.
pub(crate) fn frame_shape_thinned(lost: &str) {
    let frame = ELEMENT.with_borrow(Clone::clone);
    note_loss(
        format!("\0frame shape thinned {}", frame.as_deref().unwrap_or_default()),
        LossCode::ApproximatedFrameShape,
        format!("{}{lost}", frame.map_or_else(String::new, |f| format!("{f}: "))),
    );
}

/// Layer `name`'s drop shadow (#3734) falls mostly outside a legend row of it: its offset moves
/// more than half of the swatch's shape out of the room the row gives it. Said as a dropped effect
/// (#4109): the rows cut off what they don't show of it.
pub(crate) fn legend_shadow_past_row(name: &str) {
    note_loss(
        format!(" legend shadow past {name}"),
        LossCode::DroppedEffect,
        format!(
            "{name}: its drop shadow's offset moves it mostly outside its legend rows, so a row shows only part of it or none; a taller legend patch or a smaller offset may show it"
        ),
    );
}

/// Layer `name`'s clusters or displaced groups (#882 piece 8c) left `n` of its points ungrouped,
/// drawn alone at their own place, as a frame's grouping holds only as many as memory allows.
pub(crate) fn grouping_left_out(name: &str, n: usize) {
    if n > 0 {
        note_loss(
            format!("{name}\0grouping"),
            LossCode::ApproximatedGrouping,
            format!(
                "{name}: {n} of its points aren't clustered or displaced but drawn at their own place, as a frame groups only as many points as memory allows; filter or clip the layer to fewer points to group them all"
            ),
        );
    }
}

/// Layer `name`, drawn in symbol levels, drew `n` of its features (over all its batches) a feature
/// at a time, past what the memory left lets its levels hold waiting.
pub(crate) fn levels_past_memory(name: &str, n: usize) {
    note_loss(
        format!("{name}\0levels memory"),
        LossCode::ApproximatedLevels,
        format!(
            "{name}: {n} of its features {} drawn a feature at a time, not in symbol levels, as a frame holds only as many waiting as memory allows; filter or clip the layer to fewer features to draw them all in levels",
            if n == 1 { "is" } else { "are" }
        ),
    );
}

/// Layer `name`, read in place from its source and drawn in symbol levels, drew its levels a batch
/// of features at a time: a later batch's lower marks or strokes may cover an earlier one's upper.
pub(crate) fn levels_by_batch(name: &str) {
    note_loss(
        format!("{name}\0batched levels"),
        LossCode::ApproximatedLevels,
        format!(
            "{name}: read in place from its file, it draws its symbol levels a batch of features at a time, so where batches overlap a later one's lower levels may cover an earlier one's upper ones"
        ),
    );
}

/// Layer `name`, set to be filled outside its polygons, draws them as they are, the setting kept:
/// `why` ([`rustgis_map::Layer::inverted_apart_on`]: styled feature by feature, extruded, read in
/// place, the globe).
pub(crate) fn inverted_not_drawn(name: &str, why: &str) {
    note_loss(
        format!("{name}\0inverted kept\0{why}"),
        LossCode::ApproximatedPolygonsInverted,
        format!("{name}: it draws its polygons filled, not the map outside them, while {why}"),
    );
}

/// Layer `name`, set to be filled outside its polygons, draws them as they are: copying the rings
/// it cuts out of the view would take more memory than there is.
pub(crate) fn inverted_past_memory(name: &str) {
    note_loss(
        format!("{name}\0inverted past memory"),
        LossCode::ApproximatedPolygonsInverted,
        format!(
            "{name}: it draws its polygons filled, not the map outside them: their rings in view have more vertices than memory allows copying; zoom in, or filter or clip the layer to fewer features"
        ),
    );
}

/// Layer `name`, set to draw its features merged, draws them apart on the globe.
pub(crate) fn merged_on_the_globe(name: &str) {
    note_loss(
        format!("{name}\0merged on the globe"),
        LossCode::ApproximatedMergedFeatures,
        format!("{name}: on the globe it draws its features apart, not merged: the flat map merges them"),
    );
}

/// Layer `name` is set to draw its features merged and draws them apart, the setting kept: `why`
/// ([`rustgis_map::Layer::merged_apart`]).
pub(crate) fn merged_kept_not_drawn(name: &str, why: &str) {
    note_loss(
        format!("{name}\0merged kept\0{why}"),
        LossCode::ApproximatedMergedFeatures,
        format!("{name}: it draws its features apart, not merged, while {why}"),
    );
}

/// Layer `name`, set to draw its features merged, draws them apart: its lines and polygons have
/// more vertices than memory allows merging ([`rustgis_map::merge::merge`]).
pub(crate) fn merged_past_memory(name: &str) {
    note_loss(
        format!("{name}\0merged past memory"),
        LossCode::ApproximatedMergedFeatures,
        format!(
            "{name}: it draws its features apart, not merged: they have more vertices than memory allows merging; filter or clip the layer to fewer features to merge them"
        ),
    );
}

/// Layer `name`, read in place from its source, is set to draw its features merged and draws them
/// apart: its batches and the features of each view change from frame to frame.
pub(crate) fn merged_read_in_place(name: &str) {
    note_loss(
        format!("{name}\0merged in place"),
        LossCode::ApproximatedMergedFeatures,
        format!("{name}: read in place from its file, it draws its features apart, not merged: load all its features to merge them"),
    );
}

/// Displaced points of layer `name`, drawn in symbol levels, whose marks went down a point at a
/// time: a displacement group's points are drawn after the layer's other features, each whole.
pub(crate) fn displaced_marks_unlevelled(name: &str) {
    note_loss(
        format!("{name}\0displaced levels"),
        LossCode::ApproximatedLevels,
        format!("{name}: its displaced points draw their marks a point at a time, not in symbol levels as its other points do"),
    );
}

/// Layer `name`, with strokes that fade along its lines, is drawn from its thinned copy, on which a
/// winding stretch is shorter than it is: memory has no room for its full shapes.
pub(crate) fn fade_thinned(name: &str) {
    note_loss(
        format!("{name}\0fade thinned"),
        LossCode::ApproximatedLineGradient,
        format!(
            "{name}: the colours along its lines may shift a little as you zoom: its lines have more vertices than memory allows drawing at full detail; filter or clip the layer to fewer features to keep them still"
        ),
    );
}

/// A stroke of the layer being drawn ([`layer`]) that fades along its line is kept as pictures in a
/// PDF or SVG. Outside any layer (a legend's swatch), under a key no layer's can be.
pub(crate) fn fade_pictured() {
    let layer = LAYER.with_borrow(Clone::clone);
    let key = layer.as_ref().map_or("\0fade picture\0outside".into(), |name| format!("{name}\0fade picture"));
    let name = layer.as_deref().unwrap_or("Lines outside any layer");
    let its = if layer.is_some() { "its" } else { "their" };
    note_loss(
        key,
        LossCode::ApproximatedLineGradient,
        format!("{name}: {its} colour gradients along lines are pictures, not vectors, in the exported file"),
    );
}

/// What a block diagram's walls drew of walls layer `name`: `n` of the polygons along them fill
/// with a gradient or shapeburst, which walls don't draw.
pub(crate) fn walls_left_plain(name: &str, n: usize) {
    note(
        format!("{name}\0walls"),
        format!(
            "{name}: gradient and shapeburst fills aren't drawn on the block diagram's walls, so {n} of its polygons along them show there in their solid fill or the walls' colour"
        ),
    );
}

/// Counts `n` of layer `name`'s points (or lines) in view left out of the obstacles for labels (#3526), as a
/// frame holds only as many as memory allows. The count is of the layer's chunks and of a tilted
/// view's bands together: said when what frames approximated is taken ([`flush_obstacles_left`]).
pub(crate) fn obstacles_left_out(name: &str, n: usize) {
    if n > 0 {
        EVENTS.set(EVENTS.get().wrapping_add(1));
    }
    OBSTACLES_LEFT.with(|m| {
        let mut m = m.borrow_mut();
        let c = m.entry(name.to_string()).or_insert(0);
        *c = c.saturating_add(n);
    });
}

/// What [`obstacles_left_out`] has counted so far, to put back with [`obstacles_uncount`] when a
/// frame drawn again forgets the attempt before it (nothing may take what frames approximated in
/// between, as [`keep`] does).
pub(crate) fn obstacles_counted() -> std::collections::BTreeMap<String, usize> {
    OBSTACLES_LEFT.with(|m| m.borrow().clone())
}

/// Puts back what [`obstacles_counted`] gave.
pub(crate) fn obstacles_uncount(counted: std::collections::BTreeMap<String, usize>) {
    OBSTACLES_LEFT.with(|m| *m.borrow_mut() = counted);
}

/// Notes what [`obstacles_left_out`] counted, a notice for each layer, and forgets it.
fn flush_obstacles_left() {
    for (name, n) in OBSTACLES_LEFT.with(|m| std::mem::take(&mut *m.borrow_mut())) {
        note_loss(
            format!("{name}\0obstacles"),
            LossCode::ApproximatedLabelObstacles,
            format!(
                "{name}: {n} points, lines or polygons in view aren't kept off by labels, as a frame holds only as many obstacles as memory allows and walks only so much of its lines, outlines and fills; zoom in or filter the layer"
            ),
        );
    }
}

/// What a block diagram's top band (#2607) drew of layer `name`: `n` of the polygons along it
/// fill with hatches, markers, gradients or shapebursts, which the band leaves off.
pub(crate) fn band_left_plain(name: &str, n: usize) {
    note(
        format!("{name}\0band"),
        format!(
            "{name}: the block diagram's top band shows solid fills only, so {n} of its polygons along the walls show there without their hatches, markers, gradients or shapebursts"
        ),
    );
}

/// What a block diagram's top band (#2607) drew of layer `name`, its thickness read from `field`:
/// `n` of its polygons along the walls have no value over 0 there, so no band under them.
pub(crate) fn band_unmeasured(name: &str, field: &str, n: usize) {
    note(
        format!("{name}\0band thickness"),
        format!(
            "{name}: {n} of its polygons along the block diagram's walls have no thickness over 0 in field '{field}', so its top band leaves them out"
        ),
    );
}

/// What a block diagram's top band (#2607) drew of layer `name` when its thickness `field` isn't a
/// numeric field of it (deleted, renamed or turned to text since it was set): no band.
pub(crate) fn band_no_field(name: &str, field: &str) {
    note(
        format!("{name}\0band field"),
        format!(
            "{name}: the block diagram's top band takes its thickness from field '{field}', which isn't a numeric field of it, so there is no band"
        ),
    );
}

/// What a block diagram's top band (#2607) drew of layer `name` where it is thicker than the
/// ground stands over the base: `n` of its stretches along the walls stop at the base.
pub(crate) fn band_at_base(name: &str, n: usize) {
    note(
        format!("{name}\0band base"),
        format!(
            "{name}: the block diagram's top band is thicker than the ground stands over the base along {n} stretches of the walls, so it stops at the base there"
        ),
    );
}

/// What a block diagram's walls drew of the water's bed raster `name` (#2434): it has no heights
/// along `n` stretches of the walls' water, in `bodies` water bodies, where the floor is the
/// water's depth or field instead (no water there without either).
pub(crate) fn bed_unread(name: &str, n: usize, bodies: usize) {
    let stretches = if n == 1 { "1 stretch".to_string() } else { format!("{n} stretches") };
    let bodies = if bodies == 1 { "1 water body".to_string() } else { format!("{bodies} water bodies") };
    note(
        format!("{name}\0bed"),
        format!(
            "{name}: the block's water bed has no heights along {stretches} of the walls' water, in {bodies}, so there the walls show the water down to its depth or field (none without either)"
        ),
    );
}

/// Notes a block's water bed (#2434) named by a layer `name` that isn't a raster (renamed or
/// added to the bed's name): the walls read no bed from it.
pub(crate) fn bed_not_raster(name: &str) {
    note(
        format!("{name} bed layer"),
        format!(
            "{name}: the block's water bed isn't a raster layer, so the walls show the water down to its depth or field (none without either) until a raster layer of that name is there"
        ),
    );
}

/// What to say of a block diagram whose `share` (0 to 1) of the ground it read for its base
/// had no height (off the DEM, the DEM's nodata, an elevation tile that failed), taken as 0
/// ([`crate::terrain::Block::without_height_notice`]).
pub(crate) fn ground_without_height_text(share: f64) -> String {
    let pct = share * 100.0;
    let said = if pct < 1.0 { "under 1%".to_string() } else { format!("about {:.0}%", pct.round()) };
    format!(
        "Block diagram: {said} of the ground in it has no height (off the DEM, the DEM's nodata, or elevation tiles that failed), so it is taken as 0 m and the base goes below that"
    )
}

/// What to say of `n` elevation tiles in a 3D terrain's view that couldn't be read, with no
/// coarser tile to stand in for them ([`crate::terrain::Ground::failed_tiles_notice`]).
pub(crate) fn terrain_tiles_failed_text(n: usize) -> String {
    let tiles = if n == 1 { "1 elevation tile".to_string() } else { format!("{n} elevation tiles") };
    format!("3D terrain: {tiles} in view couldn't be read, so the ground they cover has no height and is drawn at 0 m")
}

/// Notes [`terrain_tiles_failed_text`] as a loss (the ground is drawn at 0 m): one notice of the
/// kind, so panning over other failing tiles is not a new notice each frame; it keeps the count
/// it was first noted with.
pub(crate) fn terrain_tiles_failed(text: String) {
    note_loss(TERRAIN_TILES.to_string(), LossCode::ApproximatedTerrainTiles, text);
}

/// The kind of the one notice of elevation tiles that couldn't be read ([`terrain_tiles_failed`]).
const TERRAIN_TILES: &str = "\0terrain tiles";

/// Whether this thread keeps the notice of elevation tiles that couldn't be read already.
pub(crate) fn terrain_tiles_kept() -> bool {
    SAID.with_borrow(|s| s.iter().any(|(key, _)| key == TERRAIN_TILES))
}

/// Forgets the notice of elevation tiles that couldn't be read, for a frame drawn again until its
/// tiles have come: its last pass says the count it drew (`complete_passes`), not its first, which
/// had tiles still on their way that may fail too.
pub(crate) fn forget_terrain_tiles() {
    SAID.with_borrow_mut(|s| s.retain(|(key, _)| key != TERRAIN_TILES));
}

/// What to say of `n` elevation tiles of tile layer `layer` that the server has no data for
/// (HTTP 404 or 410): routine over the sea, so not a loss (#3282).
pub(crate) fn elevation_no_data_text(layer: &str, n: usize) -> String {
    let tiles = if n == 1 { "1 elevation tile".to_string() } else { format!("{n} elevation tiles") };
    format!("{layer}: {tiles} in view had no data, often over the sea, and are drawn flat, without hillshade or color relief")
}

/// What to say of `n` elevation tiles of tile layer `layer` that couldn't be read, the first for
/// `reason` (#3282).
pub(crate) fn elevation_failed_text(layer: &str, n: usize, reason: &str) -> String {
    let tiles = if n == 1 { "1 elevation tile".to_string() } else { format!("{n} elevation tiles") };
    format!(
        "{layer}: {tiles} in view couldn't be read, so the ground they cover is drawn flat, without hillshade or color relief (first: {reason})"
    )
}

/// What to say of `n` tiles of a plain raster layer `layer`, read from a raster-dem source, that
/// the server has no data for (HTTP 404 or 410): not a loss, as for relief (#5292).
pub(crate) fn raster_dem_no_data_text(layer: &str, n: usize) -> String {
    let (tiles, parts, verb) =
        if n == 1 { ("1 raster tile".to_string(), "that part", "is") } else { (format!("{n} raster tiles"), "those parts", "are") };
    format!("{layer}: {tiles} in view had no data, so {parts} of its picture {verb} left out")
}

/// What to say of `n` tiles of a plain raster layer `layer`, read from a raster-dem source, that
/// couldn't be read, the first for `reason` (#5292).
pub(crate) fn raster_dem_failed_text(layer: &str, n: usize, reason: &str) -> String {
    let (tiles, parts, verb) =
        if n == 1 { ("1 raster tile".to_string(), "that part", "is") } else { (format!("{n} raster tiles"), "those parts", "are") };
    format!("{layer}: {tiles} in view couldn't be read, so {parts} of its picture {verb} left out (first: {reason})")
}

/// Notes what the elevation tiles in view that drew nothing of the map's tile layer `index`,
/// named `layer`, leave flat or out of its picture (`gaps`), each kind once a layer
/// ([`ELEVATION_TILES`]; two layers of one name each): those the server has no data for as a plain
/// notice, those that couldn't be read as a [`LossCode::DroppedReliefTiles`] or
/// [`LossCode::DroppedRasterTiles`] loss.
pub(crate) fn elevation_gaps(index: usize, layer: &str, gaps: &rustgis_tiles::ElevationGaps) {
    for entry in elevation_gap_entries(index, layer, gaps) {
        if !SAID.with(|s| add(&mut s.borrow_mut(), entry)) {
            turn_away(1);
        }
    }
}

/// [`elevation_gaps`] as (kind, notice), kept nowhere: a live layer's frame says its own layer's
/// without reading what other frames on this thread approximated.
pub(crate) fn elevation_gap_notices(index: usize, layer: &str, gaps: &rustgis_tiles::ElevationGaps) -> Vec<(String, Note)> {
    elevation_gap_entries(index, layer, gaps).into_iter().map(|(key, detail)| (key, detail.into_note())).collect()
}

fn elevation_gap_entries(index: usize, layer: &str, gaps: &rustgis_tiles::ElevationGaps) -> Vec<Entry> {
    let mut entries = elevation_gap_kind(index, layer, &gaps.relief, true);
    entries.extend(elevation_gap_kind(index, layer, &gaps.raster, false));
    entries
}

fn elevation_gap_kind(index: usize, layer: &str, gaps: &rustgis_tiles::ElevationGapCounts, relief: bool) -> Vec<Entry> {
    let kind = if relief { "relief" } else { "raster" };
    let mut entries = Vec::new();
    if gaps.no_data > 0 {
        let text = if relief { elevation_no_data_text(layer, gaps.no_data) } else { raster_dem_no_data_text(layer, gaps.no_data) };
        entries.push((format!("{ELEVATION_TILES}{kind}\0no data\0{index}\0{layer}"), Detail::Text(text)));
    }
    if gaps.failed > 0 {
        let reason = gaps.reason.as_deref().unwrap_or("unknown");
        let (code, text) = if relief {
            (LossCode::DroppedReliefTiles, elevation_failed_text(layer, gaps.failed, reason))
        } else {
            (LossCode::DroppedRasterTiles, raster_dem_failed_text(layer, gaps.failed, reason))
        };
        entries.push((format!("{ELEVATION_TILES}{kind}\0failed\0{index}\0{layer}"), Detail::Loss(code, text)));
    }
    entries
}

/// Starts the kinds of the notices of a tile layer's elevation tiles that drew nothing
/// ([`elevation_gaps`]).
const ELEVATION_TILES: &str = "\0elevation tiles\0";

/// The kinds of the notices of tile layers' elevation tiles that drew nothing this thread keeps
/// already.
pub(crate) fn elevation_gaps_kept() -> Vec<String> {
    SAID.with_borrow(|s| s.iter().filter(|(key, _)| key.starts_with(ELEVATION_TILES)).map(|(key, _)| key.clone()).collect())
}

/// Forgets the notices of tile layers' elevation tiles that drew nothing but those of the kinds
/// `kept` (said before), for a frame drawn again until its tiles have come: its last pass says
/// the counts it drew, not its first, which had tiles still on their way.
pub(crate) fn forget_elevation_gaps_but(kept: &[String]) {
    SAID.with_borrow_mut(|s| s.retain(|(key, _)| !key.starts_with(ELEVATION_TILES) || kept.contains(key)));
}

/// Notes [`ground_without_height_text`].
pub(crate) fn ground_without_height(text: String) {
    note("\0block ground".to_string(), text);
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_kept_once_named_by_its_layer_with_its_first_count_and_taken_once() {
        take();
        // Two lines drawn solid in Roads, none in Rivers: one notice, Roads', counting two.
        layer(Some("Roads"));
        dashes_drawn_solid();
        dashes_drawn_solid();
        layer(Some("Rivers"));
        layer(None);
        // Another frame, another count: the same kind, said once with the first.
        layer(Some("Roads"));
        dashes_drawn_solid();
        layer(None);
        let said = take();
        assert_eq!(said, vec![solid_dashes_text("Roads", 2)]);
        assert!(said[0].contains("2 dashed line(s)") && said[0].contains("100,000"), "{said:?}");
        assert!(take().is_empty(), "taken once");
        // Nothing approximated, nothing said.
        layer(Some("Roads"));
        layer(None);
        assert!(take().is_empty());
    }

    #[test]
    fn a_highlight_drawn_over_a_line_is_not_counted_again() {
        take();
        layer(Some("Roads"));
        dashes_drawn_solid();
        {
            let _h = Highlighting::start();
            dashes_drawn_solid();
            dashes_drawn_solid();
        }
        layer(None);
        assert_eq!(take(), vec![solid_dashes_text("Roads", 1)]);
        // Once it is over, lines count again.
        layer(Some("Roads"));
        dashes_drawn_solid();
        layer(None);
        assert!(!HIGHLIGHTING.with(Cell::get));
    }

    #[test]
    fn lines_counted_outside_a_layer_are_said_for_the_map() {
        take();
        let outside = solid_dashes_text("Lines outside any layer", 1);
        layer(None);
        dashes_drawn_solid();
        layer(None);
        assert_eq!(take(), vec![outside.clone()]);
        // Counted after the last layer, with no layer call after it (a legend's swatch): read all
        // the same.
        dashes_drawn_solid();
        assert_eq!(take(), vec![outside.clone()]);
        // A layer of any name, an empty one included, is a kind of its own, said apart.
        for name in ["", "Map", "Lines outside any layer"] {
            layer(Some(name));
            dashes_drawn_solid();
            layer(None);
            dashes_drawn_solid();
            assert_eq!(take(), vec![solid_dashes_text(name, 1), outside.clone()], "{name:?}");
        }
        // A layer being drawn keeps its count for itself.
        layer(Some("Roads"));
        dashes_drawn_solid();
        assert!(take().is_empty());
        layer(None);
        assert_eq!(take(), vec![solid_dashes_text("Roads", 1)]);
    }

    #[test]
    fn a_thread_nobody_reads_keeps_a_bounded_number() {
        take();
        for i in 0..KEPT * 2 {
            walls_left_plain(&format!("Layer {i}"), 1);
        }
        // Those turned away are counted, said in one more notice.
        let said = take();
        assert_eq!(said.len(), KEPT + 1);
        assert!(said.last().is_some_and(|s| s.starts_with(&format!("{KEPT} more kind(s)"))), "{said:?}");
        assert!(take().is_empty());
    }

    #[test]
    fn a_frame_stopped_part_way_leaves_nothing_behind() {
        take();
        {
            let _scope = LayerScope;
            layer(Some("Roads"));
            dashes_drawn_solid();
        }
        layer(None);
        assert!(take().is_empty());
    }

    #[test]
    fn restoring_keeps_what_came_before_and_since() {
        take();
        ground_without_height(ground_without_height_text(0.004));
        let kept = keep();
        walls_left_plain("Geology", 3);
        restore(kept);
        let said = take();
        assert_eq!(said.len(), 2);
        assert!(said.first().is_some_and(|s| s.contains("under 1%")), "{said:?}");
    }

    #[test]
    fn restoring_keeps_the_count_turned_away() {
        take();
        for i in 0..KEPT + 5 {
            walls_left_plain(&format!("Layer {i}"), 1);
        }
        let kept = keep();
        walls_left_plain("Later", 1);
        restore(kept);
        let said = take();
        // The 5 turned away before, and the one since that no longer fits.
        assert!(said.len() == KEPT + 1 && said.last().is_some_and(|s| s.starts_with("6 more kind(s)")), "{said:?}");
    }

    #[test]
    fn a_workers_frames_are_handed_over_whole() {
        take();
        let relay = Relay::default();
        let from_a_worker = |work: &(dyn Fn() + Sync)| {
            std::thread::scope(|s| {
                s.spawn(|| {
                    work();
                    relay.hand_over();
                });
            });
        };
        from_a_worker(&|| walls_left_plain("Geology", 3));
        let said = take_keyed(&[&relay]);
        assert!(said.len() == 1 && said[0].0 == "Geology\0walls", "{said:?}");
        assert!(take_keyed(&[&relay]).is_empty(), "taken once");
        // A worker that turned kinds away hands their number over whole.
        from_a_worker(&|| {
            for i in 0..KEPT * 2 {
                walls_left_plain(&format!("Layer {i}"), 1);
            }
        });
        let said = take_keyed(&[&relay]);
        assert!(said.len() == KEPT + 1 && said.last().is_some_and(|(_, t)| t.starts_with(&format!("{KEPT} more kind(s)"))), "{said:?}");
        // What a worker hands to a relay the map view let go of reaches no other.
        let old = Relay::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                walls_left_plain("Geology", 3);
                old.hand_over();
            });
        });
        assert!(take_keyed(&[&relay]).is_empty());
    }

    /// The plain count of kinds turned away, as [`take`] says it.
    fn plain_count(n: usize) -> String {
        format!("{n} more kind(s) of approximation in the map's frames weren't kept to be said")
    }

    #[test]
    fn a_coded_loss_past_the_kept_kinds_is_said_with_its_code() {
        // With room left for it, and with none: said with its code either way, which a strict run,
        // Python and MCP read (#4117). The plain count counts only the plain kind turned away.
        for earlier in [KEPT - 1, KEPT] {
            let (_, said) = crate::shadows_said(|| {
                for i in 0..earlier {
                    walls_left_plain(&format!("Layer {i}"), 1);
                }
                shadow_not_stood_up("Blocks", "drop shadow");
                shadow_not_stood_up("Blocks", "drop shadow");
                walls_left_plain("Late", 1);
            });
            let effects: Vec<_> = said.notices.iter().filter(|n| n.loss == Some(LossCode::DroppedEffect)).collect();
            assert_eq!(effects.len(), 1, "{earlier}: {:?}", said.notices);
            let text = effects.first().map(|n| n.text.as_str()).unwrap_or_default();
            assert!(text.contains("Blocks: its extrusions cast no drop shadow in a tilted view; the flat map draws it"), "{text}");
            assert_eq!(
                text.starts_with("1 more kind(s) of dropped.effect loss in the map's frames weren't kept to be said apart; the first: "),
                earlier == KEPT,
                "{text}"
            );
            assert_eq!(said.notices.last().map(|n| n.text.clone()), Some(plain_count(1)), "{earlier}");
            assert_eq!(said.notices.len(), KEPT + 1 + usize::from(earlier == KEPT), "{earlier}");
        }
    }

    #[test]
    fn coded_losses_past_the_kept_kinds_share_one_notice_for_each_code() {
        take();
        for i in 0..KEPT {
            walls_left_plain(&format!("Layer {i}"), 1);
        }
        shadow_not_stood_up("Blocks", "drop shadow");
        legend_shadow_past_row("Parks");
        // The same kind again (another frame): counted once.
        shadow_not_stood_up("Blocks", "drop shadow");
        grouping_left_out("Wells", 3);
        grid_labels_cut("Main map".to_string());
        grid_labels_cut("Inset".to_string());
        let said = take();
        // The kept kinds, and one notice for each code past them; nothing plain turned away.
        assert_eq!(said.len(), KEPT + 3, "{said:?}");
        let coded = |code| said.iter().filter(|n| n.loss == Some(code)).map(|n| n.text.as_str()).collect::<Vec<_>>();
        let effect = coded(LossCode::DroppedEffect);
        assert!(
            effect.len() == 1
                && effect.first().is_some_and(|t| t.starts_with("2 more kind(s) of dropped.effect loss")
                    && t.ends_with("the first: Blocks: its extrusions cast no drop shadow in a tilted view; the flat map draws it")),
            "{effect:?}"
        );
        let grouping = coded(LossCode::ApproximatedGrouping);
        assert!(
            grouping.len() == 1
                && grouping
                    .first()
                    .is_some_and(|t| t.starts_with("1 more kind(s) of approximated.grouping loss") && t.contains("Wells: 3 of its points")),
            "{grouping:?}"
        );
        // Grid labels cut keep their own notice, naming every frame.
        let cut = coded(LossCode::DroppedOffPage);
        assert!(
            cut.len() == 1 && cut.first().is_some_and(|t| t.starts_with("grid labels of 2 map frame(s)") && t.contains("Inset, Main map")),
            "{cut:?}"
        );
        assert!(take().is_empty());
    }

    #[test]
    fn a_summary_holds_a_bounded_number_of_kinds() {
        take();
        for i in 0..KEPT * 3 {
            grouping_left_out(&format!("Layer {i}"), 1);
        }
        let said = take();
        assert_eq!(said.len(), KEPT + 1, "{said:?}");
        let summary = said.last().map(|n| (n.loss, n.text.as_str()));
        assert!(
            summary.is_some_and(|(code, t)| code == Some(LossCode::ApproximatedGrouping)
                && t.starts_with(&format!("at least {KEPT} more kind(s) of approximated.grouping loss"))),
            "{summary:?}"
        );
    }

    #[test]
    fn a_coded_loss_past_the_kept_kinds_keeps_its_code_through_a_relay_and_a_restore() {
        take();
        let relay = Relay::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 0..KEPT {
                    walls_left_plain(&format!("Layer {i}"), 1);
                }
                shadow_not_stood_up("Blocks", "drop shadow");
                relay.hand_over();
            });
        });
        let said = take_keyed(&[&relay]);
        assert_eq!(said.len(), KEPT + 1, "{said:?}");
        let last = said.last().map(|(key, n)| (key.as_str(), n.loss));
        assert_eq!(last, Some(("\0more-losses\0dropped.effect", Some(LossCode::DroppedEffect))), "{said:?}");
        // What a caller kept to read on its own, put back with what came since: one summary.
        for i in 0..KEPT {
            walls_left_plain(&format!("Layer {i}"), 1);
        }
        shadow_not_stood_up("Blocks", "drop shadow");
        let kept = keep();
        shadow_not_stood_up("Towers", "outer glow");
        walls_left_plain("Late", 1);
        restore(kept);
        let said = take();
        let effect: Vec<_> = said.iter().filter(|n| n.loss == Some(LossCode::DroppedEffect)).map(|n| n.text.as_str()).collect();
        assert!(
            effect.len() == 1
                && effect.first().is_some_and(|t| t.starts_with("2 more kind(s) of dropped.effect loss") && t.contains("Blocks:")),
            "{effect:?}"
        );
        assert_eq!(said.last().map(|n| n.text.clone()), Some(plain_count(1)), "{said:?}");
    }

    #[test]
    fn summaries_of_the_same_code_merge_and_count_only_kinds_not_said_apart() {
        take();
        let relay = Relay::default();
        let from_a_worker = |work: &(dyn Fn() + Sync)| {
            std::thread::scope(|s| {
                s.spawn(|| {
                    work();
                    relay.hand_over();
                });
            });
        };
        let full_then = |name: &'static str| {
            move || {
                for i in 0..KEPT {
                    walls_left_plain(&format!("Layer {i}"), 1);
                }
                shadow_not_stood_up(name, "drop shadow");
            }
        };
        // Two workers' summaries of the same code: one notice, counting both kinds.
        from_a_worker(&full_then("Blocks"));
        from_a_worker(&full_then("Towers"));
        let said = take_keyed(&[&relay]);
        let effect: Vec<_> = said.iter().filter(|(_, n)| n.loss == Some(LossCode::DroppedEffect)).map(|(_, n)| n.text.as_str()).collect();
        assert!(
            effect.len() == 1
                && effect.first().is_some_and(|t| t.starts_with("2 more kind(s) of dropped.effect loss") && t.contains("Blocks:")),
            "{effect:?}"
        );
        assert_eq!(said.len(), KEPT + 1, "{said:?}");
        // A kind said apart already isn't counted again in a summary handed over after it.
        from_a_worker(&|| shadow_not_stood_up("Blocks", "drop shadow"));
        from_a_worker(&full_then("Blocks"));
        let said = take_keyed(&[&relay]);
        let effect: Vec<_> = said.iter().filter(|(_, n)| n.loss == Some(LossCode::DroppedEffect)).map(|(_, n)| n.text.as_str()).collect();
        assert_eq!(effect, vec!["Blocks: its extrusions cast no drop shadow in a tilted view; the flat map draws it"], "{said:?}");
        // The wall kind that no longer fits behind it is counted, plain.
        assert_eq!(said.last().map(|(_, n)| n.text.clone()), Some(plain_count(1)), "{said:?}");
    }
}

#[cfg(test)]
mod missing_font_tests {
    use super::*;

    #[test]
    fn glyph_loss_survives_a_store_full_of_wall_notices() {
        let (_, said) = crate::shadows_said(|| {
            for i in 0..KEPT {
                walls_left_plain(&format!("Layer {i}"), 1);
            }
            layer(Some("First labels"));
            missing_glyphs(['\u{10fffd}', '\u{10fffd}']);
            layer(Some("Second labels"));
            missing_glyphs(['\u{10fffd}', '\u{10fffe}']);
            layer(None);
        });
        let losses: Vec<_> = said.notices.iter().filter(|n| n.loss == Some(LossCode::DroppedGlyph)).collect();
        assert_eq!(losses.len(), 1, "{:?}", said.notices);
        assert!(losses[0].contains("2 distinct characters"), "{losses:?}");
        assert!(losses[0].contains("U+10FFFD") && losses[0].contains("U+10FFFE"), "{losses:?}");
        assert!(losses[0].contains(LossCode::DroppedGlyph.spec().action), "{losses:?}");
        assert_eq!(said.notices.len(), KEPT + 1, "{:?}", said.notices);
    }

    #[test]
    fn missing_glyph_notices_count_distinct_characters_in_their_layer() {
        let _ = take();
        layer(Some("Places"));
        missing_glyphs(['অ', 'অ', 'ກ']);
        missing_label_line();
        layer(None);
        let notes = take();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("Places: Label text was left out. 2 distinct characters"), "{notes:?}");
        assert_eq!(notes[0].loss, Some(LossCode::DroppedGlyph));
        assert!(notes[0].contains("U+0985") && notes[0].contains("U+0E81"), "{notes:?}");
        assert!(take().is_empty());
        layer(Some("Clean"));
        layer(None);
        assert!(take().is_empty(), "clean text must not report a loss");
    }

    #[test]
    fn obstacle_budget_loss_survives_a_store_full_of_wall_notices() {
        let (_, said) = crate::shadows_said(|| {
            for i in 0..KEPT {
                walls_left_plain(&format!("Layer {i}"), 1);
            }
            obstacles_left_out("Roads", 7);
        });
        let losses: Vec<_> = said.notices.iter().filter(|n| n.loss == Some(LossCode::ApproximatedLabelObstacles)).collect();
        assert_eq!(losses.len(), 1, "{:?}", said.notices);
        assert!(losses[0].contains("Roads: 7 points, lines or polygons"), "{losses:?}");
    }
}
