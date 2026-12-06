//! Long lines of the Script editor shown as one row (#3863): only how they are drawn. The text
//! keeps every byte, so the box's cursor, selection, undo and find count as before.

use std::collections::HashMap;
use std::ops::{Range, RangeInclusive};

use egui::text::{ByteIndex, CCursor, CCursorRange, CharIndex, LayoutJob, LayoutSection, TextFormat};
use egui::text_edit::TextEditOutput;
use egui::{Color32, FontId};

/// The lines drawn as one row.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Collapsed {
    /// The bytes of the script drawn with no width, in order.
    pub ranges: Vec<Range<usize>>,
    /// Each collapsed line (from 0) and how many of its characters still show.
    pub lines: Vec<(usize, usize)>,
}

/// The size a hidden byte is drawn at: so small that a megabyte of them is under a point wide, so
/// egui never wraps in them. (At a hundredth of a point a long tail still wraps, and may take the
/// line's beginning down with it, as egui breaks at the last space.)
const HIDDEN: f32 = 1e-6;

/// What stands for the rest of a collapsed line.
const MORE: char = '…';

/// The lines of `script` wider than `wrap`, but for the `open` ones; `width` is a character's.
/// A line is read only until it overflows its row; one of characters that take no width never does,
/// and is read to its end.
pub(crate) fn collapse(script: &str, wrap: f32, open: &[RangeInclusive<usize>], mut width: impl FnMut(char) -> f32) -> Collapsed {
    let mut out = Collapsed::default();
    let more = width(MORE);
    let cell = width(' ');
    let mut at = 0;
    for (n, line) in script.split_inclusive('\n').enumerate() {
        let start = at;
        at += line.len();
        if open.iter().any(|o| o.contains(&n)) {
            continue;
        }
        let text = line.trim_end_matches(['\n', '\r']);
        // Printable ASCII is a cell each in the box's monospace font, so a line of it short
        // enough fits without being walked: this runs every frame, over every line.
        if text.len() as f32 * cell <= wrap && text.bytes().all(|b| matches!(b, b' '..=b'~')) {
            continue;
        }
        // The byte and the count of the characters that show beside the `…`.
        let (mut wide, mut shown) = (0.0, (0, 0));
        for (count, (byte, c)) in text.char_indices().enumerate() {
            wide += width(c);
            if wide + more <= wrap {
                shown = (byte + c.len_utf8(), count + 1);
            }
            // egui itself wraps half a point past `wrap` (`effective_wrap_width`).
            if wide > wrap + 0.5 {
                // With nothing to show beside the `…`, the line is left to wrap.
                if shown.1 > 0 {
                    out.ranges.push(start + shown.0..start + text.len());
                    out.lines.push((n, shown.1));
                }
                break;
            }
        }
    }
    out
}

/// [`collapse`] by the widths of the box's font.
pub(crate) fn measure(ui: &egui::Ui, script: &str, wrap: f32, open: &[RangeInclusive<usize>]) -> Collapsed {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    // Each character is asked of the fonts once a call: this runs every frame, over every line.
    let mut ascii = [None; 128];
    let mut others = HashMap::new();
    ui.fonts_mut(|f| {
        collapse(script, wrap, open, |c| {
            // Past ASCII, and for a control character, measured laid out: `glyph_width` is 0 for
            // one the fonts lack, which is still drawn (a stand-in, or the browser's own glyph).
            let of = || {
                if c == '\t' || (c.is_ascii() && !c.is_ascii_control()) {
                    f.glyph_width(&font, c)
                } else {
                    f.layout_no_wrap(c.to_string(), font.clone(), Color32::WHITE).size().x
                }
            };
            match ascii.get_mut(c as usize) {
                Some(kept) => *kept.get_or_insert_with(of),
                None => *others.entry(c).or_insert_with(of),
            }
        })
    })
}

/// `job` with the bytes of `hidden` (in order) taking no room. A hidden range is one section, which
/// may stand for several of the job's: those it covers are dropped, and one it ends inside starts
/// where it ends. The text is left as it is.
pub(crate) fn hide(job: &mut LayoutJob, hidden: &[Range<usize>]) {
    if hidden.is_empty() {
        return;
    }
    let mut next = 0;
    let mut sections = Vec::with_capacity(job.sections.len());
    // Where the last hidden range put in ends: sections up to there are covered by it.
    let mut done = 0;
    for section in std::mem::take(&mut job.sections) {
        let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
        let mut from = start.max(done);
        let piece = |a: usize, b: usize, format: TextFormat| LayoutSection {
            leading_space: if a == start { section.leading_space } else { 0.0 },
            wrap_indent: section.wrap_indent,
            byte_range: ByteIndex(a)..ByteIndex(b),
            format,
        };
        while let Some(r) = hidden.get(next).filter(|r| r.start < end) {
            if from < r.start {
                sections.push(piece(from, r.start, section.format.clone()));
            }
            let font = FontId::new(HIDDEN, section.format.font_id.family.clone());
            let format = TextFormat { font_id: font, color: Color32::TRANSPARENT, line_height: Some(0.0), ..Default::default() };
            sections.push(piece(r.start, r.end, format));
            (done, from) = (r.end, r.end);
            next += 1;
        }
        if from < end {
            sections.push(piece(from, end, section.format.clone()));
        }
    }
    job.sections = sections;
}

/// The lines shown whole whatever their width: those of the cursor or the selection while the box
/// or its find bar has the focus, and the find bar's current match. While the mouse button is down
/// they stay as they were, so a selection being dragged doesn't move under it.
pub(crate) fn open_lines(
    ctx: &egui::Context,
    box_id: egui::Id,
    script: &str,
    find: &mut crate::scriptfind::Bar,
) -> Vec<RangeInclusive<usize>> {
    let key = box_id.with("open_lines");
    if ctx.input(|i| i.pointer.primary_down())
        && let Some(kept) = ctx.data(|d| d.get_temp::<Vec<RangeInclusive<usize>>>(key))
    {
        return kept;
    }
    let cursor = crate::widgets::cursor_range(ctx, box_id);
    let mut open = Vec::new();
    if let Some(c) = cursor.filter(|_| crate::scriptfind::here(ctx, box_id, find)) {
        let (at, other) = (c.primary.index.0, c.secondary.index.0);
        // The lines of the characters selected, and the cursor's own: a selection that ends at a
        // line's start holds nothing of it.
        let (a, b) = (at.min(other), at.max(other));
        open.push(lines_of(script, a..b.saturating_sub(1).max(a)));
        open.push(lines_of(script, at..at));
    }
    let typing = cursor.filter(|_| ctx.memory(|m| m.has_focus(box_id))).map(|c| c.primary.index.0);
    if let Some(found) = find.current_match(script, typing) {
        open.push(lines_of(script, found));
    }
    // A line that opens or closes moves the cursor's place (a paste ending on a long line, the down
    // arrow out of an open one, a click released below one), so with the box typed in [`follow`]
    // then brings the cursor into view.
    let changed = ctx.data(|d| d.get_temp::<Vec<RangeInclusive<usize>>>(key)).is_some_and(|kept| kept != open);
    if changed && ctx.memory(|m| m.has_focus(box_id)) {
        ctx.data_mut(|d| d.insert_temp(follow_key(box_id), true));
    }
    ctx.data_mut(|d| d.insert_temp(key, open.clone()));
    open
}

/// The lines (from 0) the characters `chars` of `script` start and end on.
fn lines_of(script: &str, chars: Range<usize>) -> RangeInclusive<usize> {
    let (mut first, mut last) = (0, 0);
    for (n, c) in script.chars().take(chars.end).enumerate() {
        if c == '\n' {
            first += usize::from(n < chars.start);
            last += 1;
        }
    }
    first..=last
}

/// After the box and its bar: another frame when this frame's keys and clicks changed the lines
/// `laid` out open.
pub(crate) fn settle(
    ctx: &egui::Context,
    box_id: egui::Id,
    script: &str,
    find: &mut crate::scriptfind::Bar,
    laid: &[RangeInclusive<usize>],
) {
    if open_lines(ctx, box_id, script, find) != laid {
        ctx.request_repaint();
    }
}

/// After the box: a press on a collapsed line's `…`, or past it, leaves the cursor beside the `…`,
/// where the press was, not at the far end of what is hidden (all of it takes no width, so egui
/// reads such a press as the line's end).
pub(crate) fn beside(ui: &egui::Ui, box_id: egui::Id, out: &TextEditOutput, collapsed: &Collapsed) {
    // Not with Shift, which stretches the selection to what was pressed.
    if !ui.input(|i| i.pointer.primary_pressed() && !i.modifiers.shift)
        || !out.response.contains_pointer()
        || !ui.memory(|m| m.has_focus(box_id))
    {
        return;
    }
    // The box's state: the output has no cursor yet in the frame of the press that focuses it.
    let Some(range) = crate::widgets::cursor_range(ui.ctx(), box_id).filter(|r| r.is_empty()) else { return };
    let at = range.primary.index.0;
    let (mut line, mut start) = (0, 0);
    for row in &out.galley.rows {
        let end = start + row.char_count_excluding_newline().0;
        if let Ok(i) = collapsed.lines.binary_search_by_key(&line, |l| l.0) {
            let shown = start + collapsed.lines[i].1;
            if at > shown && at <= end {
                crate::widgets::set_cursor_range(ui.ctx(), box_id, CCursorRange::one(CCursor::new(shown)));
                return;
            }
        }
        start += row.char_count_including_newline().0;
        line += usize::from(row.ends_with_newline);
    }
}

/// Inside the box's scroll: the cursor brought into view, once asked ([`open_lines`]).
pub(crate) fn follow(ui: &egui::Ui, box_id: egui::Id, out: &TextEditOutput) {
    if ui.data_mut(|d| d.remove_temp::<bool>(follow_key(box_id))).is_some()
        && let Some(range) = out.cursor_range
    {
        let at = out.galley.pos_from_cursor(range.primary).translate(crate::widgets::text_origin(out));
        ui.scroll_to_rect(at, None);
    }
}

fn follow_key(box_id: egui::Id) -> egui::Id {
    box_id.with("follow_cursor")
}

/// A `…` after what each collapsed line still shows.
pub(crate) fn paint(ui: &egui::Ui, out: &TextEditOutput, collapsed: &Collapsed) {
    if collapsed.lines.is_empty() {
        return;
    }
    let origin = crate::widgets::text_origin(out);
    // To the box's right edge: egui's clip for the text ends at its widest row, which here may be
    // where a beginning ends, short of its `…`.
    let mut clip = out.text_clip_rect;
    clip.max.x = out.response.rect.right();
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    let seen = painter.clip_rect();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let color = ui.visuals().weak_text_color();
    let mut line = 0;
    for row in &out.galley.rows {
        let at = row.rect().translate(origin);
        if at.top() > seen.bottom() {
            break;
        }
        // A collapsed line is one row.
        if at.bottom() >= seen.top()
            && let Ok(i) = collapsed.lines.binary_search_by_key(&line, |l| l.0)
        {
            let x = row.pos.x + row.x_offset(CharIndex(collapsed.lines[i].1)) + origin.x;
            painter.text(egui::pos2(x, at.top()), egui::Align2::LEFT_TOP, MORE, font.clone(), color);
        }
        line += usize::from(row.ends_with_newline);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
