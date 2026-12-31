//! Draws reports: a [`Doc`]'s blocks flowed onto pages (column headings repeated at the top of
//! each page, headings kept with what follows, long text split between pages), with a page
//! number footer. Layout sections are drawn as whole pages by the layout renderer.

use std::borrow::Cow;
use std::ops::Range;

use rustgis_map::layout::Layout;
use rustgis_map::report::{Block, Doc};
use rustgis_map::{Map, Rgba};
use tiny_skia::{Pixmap, PixmapPaint, Rect, Transform};

use crate::layout::MAX_PIXELS;
use crate::{paint, text};

/// Page margins and the footer band, in millimetres.
const MARGIN: f64 = 15.0;
const FOOTER: f64 = 8.0;
/// Most pages a report runs to.
pub const MAX_PAGES: usize = 5000;
/// Indent of related records.
const INDENT: f64 = 8.0;
/// Largest picture box, in millimetres.
const PICTURE_H: f64 = 70.0;
/// The heading of a record's attachment list.
const ATTACHMENTS: &str = "Attachments";
/// Most bars a chart draws.
const MAX_BARS: usize = 25;

const DARK: Rgba = Rgba::rgb(0x22, 0x22, 0x22);
const DIM: Rgba = Rgba::rgb(0x6B, 0x72, 0x80);
const ACCENT: Rgba = Rgba::rgb(0x3B, 0x82, 0xC4);
const BAND: Rgba = Rgba::rgb(0xE4, 0xE8, 0xEE);

/// One page of a report.
#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    /// Blocks flowed down the page.
    Flow(Vec<Placed>),
    /// A layout (by index in the project's layouts) as the whole page.
    Layout(usize),
}

/// A block placed on a page: its top and height in millimetres, and for text the lines that
/// fell on this page.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub block: usize,
    pub y: f64,
    pub h: f64,
    pub lines: Vec<String>,
}

/// Text width in millimetres at `pt` points, as layouts and reports draw it.
pub fn width_mm(s: &str, pt: f32, bold: bool) -> f64 {
    text::measure(s, pt, bold) as f64 * 25.4 / 96.0
}

/// [`width_mm`] in the serif a layout draws a `"font": "serif"` text in (the sans where no serif is
/// installed): the ink's width, which the line has to hold.
pub fn serif_width_mm(s: &str, pt: f32, bold: bool) -> f64 {
    let (lo, hi) = text::styled_extent(s, pt * 1.33, text::Face { bold, italic: false, serif: true, family: None }, 0.0);
    f64::from((hi - lo).max(0.0)) * 25.4 / 96.0
}

/// Point size and line height (mm) of each kind of block.
fn style(b: &Block) -> (f32, bool, f64) {
    match b {
        Block::Title(_) => (18.0, true, 11.0),
        Block::Heading { level: 0, .. } => (12.5, true, 8.0),
        Block::Heading { .. } => (10.5, true, 7.0),
        Block::Columns(_) => (8.5, true, 5.5),
        Block::SubColumns(_) => (7.5, true, 4.6),
        Block::SubRow(_) => (7.5, false, 4.4),
        Block::Stats(_) | Block::Attachments(_) => (8.5, false, 4.8),
        _ => (9.0, false, 5.0),
    }
}

/// Splits text into lines no wider than `w` millimetres at `pt` points: whole words, a word wider
/// than the line broken across lines.
pub fn wrap(s: &str, w: f64, pt: f32) -> Vec<String> {
    wrap_with(s, w, |t| width_mm(t, pt, false))
}

/// [`wrap`] with the width of a piece of text (in mm) measured by `width`: bold text, or text whose
/// tokens are filled in only when it is drawn. Every line of the text: its work grows with the
/// text's length, each word measured on a line no wider than `w`.
pub fn wrap_with(s: &str, w: f64, width: impl Fn(&str) -> f64) -> Vec<String> {
    wrap_lines(s, w, width, usize::MAX)
}

/// [`wrap_with`] that stops once it has `max` lines and one more with text, which tells a caller
/// the text goes on (a layout text draws 200 and says it is cut past them, #2346): lines with
/// nothing but spaces (no-break ones too) from `max` on are left out, so the one past it always
/// has ink. Its measures are bounded by the lines it returns (past `max`, the blank start of a
/// word is skipped unmeasured), and every word in them is broken to the width.
pub fn wrap_lines(s: &str, w: f64, width: impl Fn(&str) -> f64, max: usize) -> Vec<String> {
    wrap_lines_marked(s, w, width, max).into_iter().map(|(line, _)| line).collect()
}

/// [`wrap_lines`], each line with whether the wrap broke it off its paragraph (#5198): true when
/// more of the same line of `s` follows it, false for a paragraph's last line.
pub fn wrap_lines_marked(s: &str, w: f64, width: impl Fn(&str) -> f64, max: usize) -> Vec<(String, bool)> {
    let lines = wrap_ranges(s, w, |line| width(&joined(s, line)), max);
    lines.into_iter().map(|(line, broken)| (joined(s, &line).into_owned(), broken)).collect()
}

/// The words of `s` at `line`, a space between each two.
pub(crate) fn joined<'a>(s: &'a str, line: &[Range<usize>]) -> Cow<'a, str> {
    let word = |r: &Range<usize>| s.get(r.clone()).unwrap_or_default();
    match line {
        [one] => Cow::Borrowed(word(one)),
        many => {
            let mut out = String::new();
            for (i, r) in many.iter().enumerate() {
                out.push_str(if i > 0 { " " } else { "" });
                out.push_str(word(r));
            }
            Cow::Owned(out)
        }
    }
}

/// [`wrap_lines_marked`], each line as where its words are in `s` (drawn with a space between each
/// two, [`joined`]), for a text whose parts are drawn in looks of their own (#5198).
pub(crate) fn wrap_ranges(s: &str, w: f64, width: impl Fn(&[Range<usize>]) -> f64, max: usize) -> Vec<(Vec<Range<usize>>, bool)> {
    let past = |out: &[(Vec<Range<usize>>, bool)]| out.len() > max;
    let keep = |out: &mut Vec<(Vec<Range<usize>>, bool)>, line: Vec<Range<usize>>, broken: bool| {
        if out.len() < max || joined(s, &line).chars().any(|c| !c.is_whitespace()) {
            out.push((line, broken));
        }
    };
    let mut out = Vec::new();
    // Where `piece`, which starts at `start`, is in `s`.
    let at = |start: usize, piece: &str| start..start + piece.len();
    let mut next = 0;
    'text: for para in s.split_inclusive('\n') {
        let from = next;
        next += para.len();
        let mut line: Vec<Range<usize>> = Vec::new();
        for (offset, word) in words(para) {
            if past(&out) {
                break 'text;
            }
            // A word wider than the line (a long URL…) is broken across lines: the most of its
            // characters that fit, found by doubling then halving from its start, so a piece
            // costs a few measures of about its own length, not of the rest of the word (a long
            // word in a box narrower than a few letters stays cheap, #2346).
            // Where what is left of it starts in `s`, and that.
            let (mut start, mut word) = (from + offset, word);
            // Past the limit only ink is kept, so a blank start is skipped without measuring it.
            if out.len() >= max {
                (start, word) = inked(start, word);
            }
            while word.chars().nth(1).is_some() && !past(&out) {
                let prefix = |k: usize| word.char_indices().nth(k).map_or(word, |(i, _)| &word[..i]);
                let (mut fits, mut probe) = (1, 2);
                let mut over = loop {
                    let p = prefix(probe);
                    if width(&[at(start, p)]) > w {
                        break probe;
                    }
                    if p.len() == word.len() {
                        break 0;
                    }
                    (fits, probe) = (probe, probe * 2);
                };
                if over == 0 {
                    break;
                }
                while over - fits > 1 {
                    let mid = (fits + over) / 2;
                    if width(&[at(start, prefix(mid))]) > w {
                        over = mid;
                    } else {
                        fits = mid;
                    }
                }
                if !line.is_empty() {
                    keep(&mut out, std::mem::take(&mut line), true);
                }
                let piece = prefix(fits);
                keep(&mut out, vec![at(start, piece)], true);
                (start, word) = (start + piece.len(), &word[piece.len()..]);
                if out.len() >= max {
                    (start, word) = inked(start, word);
                }
            }
            if word.is_empty() {
                continue;
            }
            let whole = at(start, word);
            line.push(whole.clone());
            if line.len() > 1 && width(&line) > w {
                line.pop();
                keep(&mut out, std::mem::take(&mut line), true);
                line.push(whole);
            }
        }
        keep(&mut out, line, false);
        if past(&out) {
            break;
        }
    }
    out.truncate(max.saturating_add(1));
    out
}

/// `word`, at `start`, without its blank start.
fn inked(start: usize, word: &str) -> (usize, &str) {
    let ink = word.trim_start();
    (start + word.len() - ink.len(), ink)
}

pub(crate) fn word_separator(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{2007}' | '\u{202f}')
}

/// The words of a line and where each starts in it, split at its spaces: a no-break space (U+00A0, U+2007, U+202F) keeps the
/// words on either side together, as one, so `10 km` or `Fig. 1` written with one stays on a line.
fn words(line: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut next = 0;
    line.split_inclusive(word_separator).filter_map(move |piece| {
        let (at, word) = (next, piece.trim_end_matches(word_separator));
        next += piece.len();
        (!word.is_empty()).then_some((at, word))
    })
}

/// The size a picture is drawn at, in millimetres, within the content width and height.
fn picture_box(w: u32, h: u32, content_w: f64, content_h: f64) -> (f64, f64) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let bw = (content_w * 0.6).max(10.0);
    let s = (bw / w).min(PICTURE_H.min(content_h - 4.0).max(5.0) / h);
    (w * s, h * s)
}

/// How many of a chart's `n` bars a page of `doc` draws: the rest are left off.
pub fn bars_drawn(doc: &Doc, n: usize) -> usize {
    chart_bars(n, content_height(doc)).min(n)
}

/// The height between a flowing page's margins, in millimetres.
fn content_height(doc: &Doc) -> f64 {
    ((flow_size(doc).1 - MARGIN - FOOTER).max(MARGIN + 20.0)) - MARGIN
}

/// How many bars of a chart fit on a page (the rest are left off).
fn chart_bars(n: usize, content_h: f64) -> usize {
    n.clamp(1, MAX_BARS).min((((content_h - 11.0) / 5.0).floor().max(1.0)) as usize)
}

/// Heights in millimetres of a block (text blocks are measured line by line when placed).
fn height(b: &Block, content_w: f64, content_h: f64) -> f64 {
    let (_, _, lh) = style(b);
    match b {
        Block::Stats(v) => lh * v.len().max(1) as f64 + 1.5,
        Block::Attachments(v) => lh * (v.len().max(1) + 1) as f64,
        Block::Picture { width, height, .. } => picture_box(*width, *height, content_w, content_h).1 + 3.0,
        Block::Chart { bars, .. } => 8.0 + 5.0 * chart_bars(bars.len(), content_h) as f64 + 3.0,
        Block::PageBreak | Block::Layout(_) => 0.0,
        _ => lh,
    }
}

/// Flows the blocks onto pages.
///
/// Stops early once its run is cancelled: a caller that can be cancelled checks for that after it.
pub fn paginate(doc: &Doc) -> Vec<Page> {
    let content_w = (doc.width - 2.0 * MARGIN).max(10.0);
    let bottom = (doc.height - MARGIN - FOOTER).max(MARGIN + 20.0);
    let content_h = bottom - MARGIN;
    let mut pages: Vec<Page> = Vec::new();
    let mut cur: Vec<Placed> = Vec::new();
    let mut y = MARGIN;
    // The column headings in force, repeated at the top of a new page before rows.
    let mut columns: Option<usize> = None;
    let mut sub_columns: Option<usize> = None;
    let flush = |pages: &mut Vec<Page>, cur: &mut Vec<Placed>, y: &mut f64| {
        if !cur.is_empty() {
            pages.push(Page::Flow(std::mem::take(cur)));
        }
        *y = MARGIN;
    };
    for (i, b) in doc.blocks.iter().enumerate() {
        // Before each block that may be long (one text is at most 100,000 characters), and now and
        // then among the short ones.
        let look = i % 1024 == 0 || matches!(b, Block::Text(_) | Block::Stats(_) | Block::Attachments(_));
        if pages.len() >= MAX_PAGES || (look && rustgis_data::progress::check().is_err()) {
            break;
        }
        match b {
            Block::PageBreak => {
                flush(&mut pages, &mut cur, &mut y);
                continue;
            }
            Block::Layout(l) => {
                flush(&mut pages, &mut cur, &mut y);
                pages.push(Page::Layout(*l));
                continue;
            }
            Block::Heading { .. } | Block::Title(_) => {
                columns = None;
                sub_columns = None;
            }
            Block::Columns(_) => {
                columns = Some(i);
                sub_columns = None;
            }
            Block::SubColumns(_) => sub_columns = Some(i),
            Block::Row(_) => sub_columns = None,
            _ => {}
        }
        // Blocks made of lines (text, statistics, attachments) split between pages when they
        // don't fit, however long they are.
        let line_block: Option<Vec<String>> = match b {
            Block::Text(t) => Some(wrap(t, content_w, style(b).0)),
            Block::Stats(v) => Some(v.clone()),
            Block::Attachments(names) => {
                Some(std::iter::once(ATTACHMENTS.to_string()).chain(names.iter().map(|a| format!("• {a}"))).collect())
            }
            _ => None,
        };
        if let Some(all) = line_block {
            let (_, _, lh) = style(b);
            let mut lines = all.into_iter().peekable();
            while lines.peek().is_some() && pages.len() < MAX_PAGES {
                let room = ((bottom - y) / lh).floor().max(0.0) as usize;
                if room == 0 {
                    flush(&mut pages, &mut cur, &mut y);
                    continue;
                }
                let part: Vec<String> = lines.by_ref().take(room).collect();
                let h = lh * part.len() as f64;
                cur.push(Placed { block: i, y, h, lines: part });
                y += h + 1.5;
            }
            continue;
        }
        let h = height(b, content_w, content_h);
        // Headings and column headings stay with what follows them, down to the first record
        // (a heading, its column headings and one row move to a new page together).
        let keep = if matches!(b, Block::Heading { .. } | Block::Columns(_) | Block::SubColumns(_) | Block::Title(_)) {
            let mut k = 0.0;
            for next in doc.blocks.iter().skip(i + 1).take(6) {
                k += height(next, content_w, content_h).min(content_h / 2.0);
                if !matches!(next, Block::Heading { .. } | Block::Columns(_) | Block::SubColumns(_)) {
                    break;
                }
            }
            k.max(5.0)
        } else {
            0.0
        };
        if y + h + keep > bottom && !cur.is_empty() {
            flush(&mut pages, &mut cur, &mut y);
            // Rows carried onto a new page get their column headings again.
            if matches!(b, Block::Row(_) | Block::SubRow(_) | Block::SubColumns(_))
                && let Some(c) = columns
                && let Some(cb) = doc.blocks.get(c)
            {
                let ch = height(cb, content_w, content_h);
                cur.push(Placed { block: c, y, h: ch, lines: Vec::new() });
                y += ch;
            }
            if matches!(b, Block::SubRow(_))
                && let Some(c) = sub_columns
                && let Some(cb) = doc.blocks.get(c)
            {
                let ch = height(cb, content_w, content_h);
                cur.push(Placed { block: c, y, h: ch, lines: Vec::new() });
                y += ch;
            }
        }
        cur.push(Placed { block: i, y, h, lines: Vec::new() });
        y += h;
    }
    if !cur.is_empty() && pages.len() < MAX_PAGES {
        pages.push(Page::Flow(cur));
    }
    if pages.is_empty() {
        pages.push(Page::Flow(Vec::new()));
    }
    pages
}

/// Draws page `n` (0-based) at `dpi`, returning it and its size in millimetres. `layouts` and
/// `maps` are the project's, for layout pages.
pub fn draw_page(
    doc: &Doc,
    pages: &[Page],
    n: usize,
    dpi: f64,
    layouts: &[Layout],
    maps: &mut [Map],
) -> Result<(Pixmap, f64, f64), String> {
    let page = pages.get(n).ok_or("no such report page")?;
    let dpi = if dpi.is_finite() { dpi.clamp(24.0, 600.0) } else { 96.0 };
    if let Page::Layout(li) = page {
        let l = layouts.get(*li).ok_or("no such report layout")?;
        let info = crate::layout::PageInfo { page: n + 1, pages: pages.len(), page_name: String::new() };
        return crate::layout::render(l, maps, dpi, &info).map(|pm| (pm, l.width, l.height));
    }
    flow_canvas(doc, pages, n, dpi, false)
        .map(|(pm, w, h)| (pm.into_pixmap(), w, h))
        .ok_or_else(|| "the page is too large to draw".to_string())
}

/// Page `n` as a vector PDF page: a layout's as [`crate::layout::render_drawing`] keeps it, a
/// flowing page's text, bands and charts as vectors and its pictures as pictures at `dpi`; with
/// the names of a layout's frames drawn as pictures (see `render_drawing`).
pub fn pdf_page(
    doc: &Doc,
    pages: &[Page],
    n: usize,
    dpi: f64,
    layouts: &[Layout],
    maps: &mut [Map],
) -> Result<(crate::pdf::Page, Vec<(u32, String)>), String> {
    let page = pages.get(n).ok_or("no such report page")?;
    let dpi = if dpi.is_finite() { dpi.clamp(24.0, 600.0) } else { 96.0 };
    if let Page::Layout(li) = page {
        let l = layouts.get(*li).ok_or("no such report layout")?;
        let info = crate::layout::PageInfo { page: n + 1, pages: pages.len(), page_name: String::new() };
        return crate::layout::render_drawing(l, maps, dpi, &info)
            .map(|(d, pictured)| (crate::pdf::Page::drawing(d, l.width, l.height), pictured));
    }
    let (pm, w, h) = flow_canvas(doc, pages, n, dpi, true).ok_or("the page is too large to draw")?;
    pm.into_drawing().map(|d| (crate::pdf::Page::drawing(d, w, h), Vec::new())).ok_or_else(|| "the page is too large to draw".to_string())
}

/// What drawing page `n` at `dpi` for an export of `format` ("PNG" or "PDF") does to its
/// resolution (#3463): a layout's page as a layout export says it
/// ([`crate::layout::page_scale_notice`]), a flowing page when the page budget ([`MAX_PIXELS`])
/// draws it at a lower dpi than asked. `None` when it is drawn at the resolution asked.
pub fn page_scale_notice(doc: &Doc, pages: &[Page], n: usize, dpi: f64, layouts: &[Layout], maps: &[Map], format: &str) -> Option<String> {
    let dpi = if dpi.is_finite() { dpi.clamp(24.0, 600.0) } else { 96.0 };
    match pages.get(n)? {
        Page::Layout(li) => crate::layout::page_scale_notice(&crate::layout::anchored_page(layouts.get(*li)?, maps), dpi, format),
        Page::Flow(_) => {
            let k = flow_scale(doc, dpi);
            let asked = dpi / 25.4;
            (k < asked * (1.0 - 1e-6)).then(|| {
                let limits = format!("a page holds at most {:.0} million pixels", MAX_PIXELS / 1e6);
                let drawn = (k * 25.4).floor();
                let wanted = dpi.round();
                if format == "PNG" {
                    let (w, h) = flow_pixels(doc, dpi, k);
                    format!("The PNG is drawn at {drawn} dpi, not the {wanted} dpi asked: {limits}, so it is {w} × {h} pixels")
                } else {
                    format!("The {format}'s pictures and the detail of its vectors are drawn at {drawn} dpi, not the {wanted} dpi asked: {limits}")
                }
            })
        }
    }
}

/// A flowing page's size in millimetres, as it is drawn.
fn flow_size(doc: &Doc) -> (f64, f64) {
    (doc.width.clamp(10.0, 5000.0), doc.height.clamp(10.0, 5000.0))
}

/// The pixels a millimetre a flowing page is drawn at for `dpi`: fewer than asked when the page
/// would pass [`MAX_PIXELS`].
fn flow_scale(doc: &Doc, dpi: f64) -> f64 {
    let (wmm, hmm) = flow_size(doc);
    let mut k = dpi / 25.4; // pixels per millimetre
    let px = wmm * k * hmm * k;
    if px > MAX_PIXELS {
        k *= (MAX_PIXELS / px).sqrt();
    }
    k
}

/// Flowing page pixel dimensions for `dpi` and its already-clamped scale `k`.
fn flow_pixels(doc: &Doc, dpi: f64, k: f64) -> (u32, u32) {
    let (wmm, hmm) = flow_size(doc);
    let asked = dpi / 25.4;
    let floor = |mm: f64| (mm * k).floor().max(1.0) as u32;
    if k < asked {
        return (floor(wmm), floor(hmm));
    }
    // Keep normal rounding at the requested scale only while the rounded integer area fits.
    let (rw, rh) = ((wmm * k).round().max(1.0) as u32, (hmm * k).round().max(1.0) as u32);
    if f64::from(rw) * f64::from(rh) <= MAX_PIXELS { (rw, rh) } else { (floor(wmm), floor(hmm)) }
}

/// Flowing page `n` on a canvas `dpi` dots an inch (recording when `record`), and its size in
/// millimetres; `None` for a layout's page.
fn flow_canvas(doc: &Doc, pages: &[Page], n: usize, dpi: f64, record: bool) -> Option<(crate::Canvas, f64, f64)> {
    let Some(Page::Flow(items)) = pages.get(n) else { return None };
    let (wmm, hmm) = flow_size(doc);
    let k = flow_scale(doc, dpi);
    let (pw, ph) = flow_pixels(doc, dpi, k);
    let mut pm = if record { crate::Canvas::try_recording(pw, ph)? } else { crate::Canvas::try_new(pw, ph)? };
    pm.fill(tiny_skia::Color::WHITE);
    let content_w = (wmm - 2.0 * MARGIN).max(10.0);
    let content_h = ((hmm - MARGIN - FOOTER).max(MARGIN + 20.0)) - MARGIN;
    let kf = k as f32;
    let at = |mm: f64| (mm * k) as f32;
    let pt_px = |pt: f32| pt * (k * 25.4 / 72.0) as f32;
    // Fits text into `w` millimetres, ending it with an ellipsis when cut.
    let fit = |s: &str, w: f64, pt: f32, bold: bool| -> String {
        if width_mm(s, pt, bold) <= w {
            return s.to_string();
        }
        let mut t: String = s.chars().take(200).collect();
        while !t.is_empty() && width_mm(&format!("{t}…"), pt, bold) > w {
            t.pop();
        }
        format!("{t}…")
    };
    for it in items {
        let Some(b) = doc.blocks.get(it.block) else { continue };
        let (pt, bold, lh) = style(b);
        let mid = |row: f64| at(it.y + row * lh + lh / 2.0);
        match b {
            Block::Title(t) => {
                text::text_at(&mut pm, &fit(t, content_w, pt, true), at(MARGIN), mid(0.0), pt_px(pt), DARK, true, text::Align::Left, false);
                if let Some(r) = Rect::from_xywh(at(MARGIN), at(it.y + it.h - 1.5), at(content_w), (0.6 * k) as f32) {
                    pm.fill_rect(r, &paint(ACCENT, 1.0), Transform::identity(), None);
                }
            }
            Block::Heading { level, text: t } => {
                let x = MARGIN + *level as f64 * 4.0;
                let color = if *level == 0 { ACCENT } else { DARK };
                text::text_at(&mut pm, &fit(t, content_w, pt, true), at(x), mid(0.0), pt_px(pt), color, bold, text::Align::Left, false);
            }
            Block::Columns(cols) | Block::Row(cols) | Block::SubColumns(cols) | Block::SubRow(cols) => {
                let sub = matches!(b, Block::SubColumns(_) | Block::SubRow(_));
                let (x0, w) = if sub { (MARGIN + INDENT, content_w - INDENT) } else { (MARGIN, content_w) };
                if matches!(b, Block::Columns(_) | Block::SubColumns(_))
                    && let Some(r) = Rect::from_xywh(at(x0), at(it.y), at(w), at(it.h))
                {
                    pm.fill_rect(r, &paint(BAND, if sub { 0.6 } else { 1.0 }), Transform::identity(), None);
                }
                let n = cols.len().max(1);
                let cw = w / n as f64;
                for (c, v) in cols.iter().enumerate() {
                    let x = x0 + cw * c as f64 + 1.0;
                    text::text_at(&mut pm, &fit(v, cw - 2.0, pt, bold), at(x), mid(0.0), pt_px(pt), DARK, bold, text::Align::Left, false);
                }
                if matches!(b, Block::Row(_))
                    && let Some(r) = Rect::from_xywh(at(x0), at(it.y + it.h) - 0.5 * kf.min(2.0), at(w), (0.2 * k).max(1.0) as f32)
                {
                    pm.fill_rect(r, &paint(BAND, 1.0), Transform::identity(), None);
                }
            }
            Block::Stats(_) => {
                let lines = &it.lines;
                for (row, l) in lines.iter().enumerate() {
                    text::text_at(
                        &mut pm,
                        &fit(l, content_w, pt, false),
                        at(MARGIN + 2.0),
                        mid(row as f64),
                        pt_px(pt),
                        DARK,
                        false,
                        text::Align::Left,
                        false,
                    );
                }
                if let Some(r) = Rect::from_xywh(at(MARGIN), at(it.y), (0.6 * k) as f32, at(lh * lines.len().max(1) as f64)) {
                    pm.fill_rect(r, &paint(ACCENT, 1.0), Transform::identity(), None);
                }
            }
            Block::Attachments(_) => {
                for (row, l) in it.lines.iter().enumerate() {
                    // The heading line in grey and bold, then the names.
                    let head = l == ATTACHMENTS;
                    text::text_at(
                        &mut pm,
                        &fit(l, content_w - INDENT, pt, head),
                        at(MARGIN + INDENT),
                        mid(row as f64),
                        pt_px(pt),
                        if head { DIM } else { DARK },
                        head,
                        text::Align::Left,
                        false,
                    );
                }
            }
            Block::Picture { image, width, height } => {
                let (w, h) = picture_box(*width, *height, content_w, content_h);
                if let Some(img) = crate::picture::decoded(image) {
                    let (bw, bh) = (at(w), at(h));
                    let t = Transform::from_row(
                        bw / img.width() as f32,
                        0.0,
                        0.0,
                        bh / img.height() as f32,
                        at(MARGIN + INDENT),
                        at(it.y + 1.0),
                    );
                    let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
                    pm.draw_pixmap(0, 0, Pixmap::as_ref(&img), &paint, t, None);
                }
            }
            Block::Chart { title, bars } => {
                text::text_at(
                    &mut pm,
                    &fit(title, content_w, 10.0, true),
                    at(MARGIN),
                    at(it.y + 4.0),
                    pt_px(10.0),
                    DARK,
                    true,
                    text::Align::Left,
                    false,
                );
                let max = bars.iter().map(|b| b.1).fold(0.0_f64, f64::max);
                let label_w = content_w * 0.3;
                let bar_w = content_w - label_w - 22.0;
                for (row, (name, v)) in bars.iter().take(chart_bars(bars.len(), content_h)).enumerate() {
                    let y = it.y + 8.0 + 5.0 * row as f64;
                    text::text_at(
                        &mut pm,
                        &fit(name, label_w - 2.0, 8.0, false),
                        at(MARGIN),
                        at(y + 2.5),
                        pt_px(8.0),
                        DARK,
                        false,
                        text::Align::Left,
                        false,
                    );
                    let w = if max > 0.0 { (bar_w * (v.max(0.0) / max)).max(0.3) } else { 0.3 };
                    if let Some(r) = Rect::from_xywh(at(MARGIN + label_w), at(y + 0.8), at(w), at(3.4)) {
                        pm.fill_rect(r, &paint(ACCENT, 1.0), Transform::identity(), None);
                    }
                    let num = rustgis_map::symbology::fmt_num(*v);
                    text::text_at(
                        &mut pm,
                        &num,
                        at(MARGIN + label_w + w + 1.5),
                        at(y + 2.5),
                        pt_px(7.5),
                        DIM,
                        false,
                        text::Align::Left,
                        false,
                    );
                }
            }
            Block::Text(_) => {
                for (row, l) in it.lines.iter().enumerate() {
                    text::text_at(&mut pm, l, at(MARGIN), mid(row as f64), pt_px(pt), DARK, false, text::Align::Left, false);
                }
            }
            Block::PageBreak | Block::Layout(_) => {}
        }
    }
    // Footer: the title and the page number.
    let fy = at(hmm - MARGIN + 2.0);
    text::text_at(&mut pm, &fit(&doc.title, content_w * 0.6, 7.5, false), at(MARGIN), fy, pt_px(7.5), DIM, false, text::Align::Left, false);
    let num = format!("Page {} of {}", n + 1, pages.len());
    let nw = width_mm(&num, 7.5, false);
    text::text_at(&mut pm, &num, at(MARGIN + content_w - nw), fy, pt_px(7.5), DIM, false, text::Align::Left, false);
    Some((pm, wmm, hmm))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(rows: usize) -> Doc {
        let mut blocks = vec![Block::Title("Cities".into()), Block::Heading { level: 0, text: "Region: West".into() }];
        blocks.push(Block::Columns(vec!["name".into(), "pop".into()]));
        for i in 0..rows {
            blocks.push(Block::Row(vec![format!("City {i}"), i.to_string()]));
        }
        blocks.push(Block::Stats(vec!["Count: 3".into()]));
        blocks.push(Block::Text("word ".repeat(3000)));
        blocks.push(Block::Chart { title: "Records per region".into(), bars: vec![("West".into(), 3.0), ("East".into(), 1.0)] });
        Doc { title: "Cities".into(), width: 215.9, height: 279.4, blocks }
    }

    /// A word wider than the line breaks into pieces that each fit, nothing lost, found in a few
    /// measures a piece rather than one a character (a hostile 2000-character word stays cheap).
    #[test]
    fn a_long_word_breaks_in_few_measures() {
        let word = "x".repeat(2000);
        let count = std::cell::Cell::new(0usize);
        let lines = wrap_with(&word, 40.0, |t| {
            count.set(count.get() + 1);
            width_mm(t, 7.0, false)
        });
        assert!(lines.len() > 10, "{} lines", lines.len());
        assert!(lines.iter().all(|l| width_mm(l, 7.0, false) <= 40.0), "every piece fits");
        assert_eq!(lines.concat(), word, "nothing lost");
        assert!(count.get() < 20 * lines.len(), "{} measures for {} lines", count.get(), lines.len());
    }

    /// Every word of a long paragraph is broken to the width, however many (#2346); the lines stop
    /// one past the limit, which tells the caller the text goes on, whatever ends them.
    #[test]
    fn a_long_text_wraps_every_word_and_stops_one_line_past_its_limit() {
        let fit = |t: &str| width_mm(t, 7.0, false);
        let words = vec!["word"; 6000].join(" ");
        let lines = wrap_with(&words, 40.0, fit);
        assert_eq!(lines.join(" "), words, "every word kept");
        assert!(lines.iter().all(|l| fit(l) <= 40.0), "and broken to fit");
        let few = wrap_lines(&words, 40.0, fit, 10);
        assert_eq!(few, lines[..11], "one line past the limit");
        let many = vec!["line"; 3000].join("\n");
        assert_eq!(wrap_with(&many, 40.0, fit).len(), 3000, "with no limit, every line");
        assert_eq!(wrap_lines(&many, 40.0, fit, 2000).len(), 2001, "past a limit, one line more");
        let long = "x".repeat(5000);
        assert_eq!(wrap_lines(&long, 0.5, fit, 10).len(), 11, "or pieces of one word");
    }

    /// Past its limit the line that tells the text goes on has text: blank lines before it are
    /// left out, so a caller sees ink there (#2346); blank lines alone past it are dropped.
    #[test]
    fn the_line_past_the_limit_has_text() {
        let fit = |t: &str| width_mm(t, 7.0, false);
        let text = format!("{}\n\nZ", vec!["a"; 200].join("\n"));
        let lines = wrap_lines(&text, 40.0, fit, 200);
        assert_eq!(lines.len(), 201);
        assert_eq!(lines[199], "a");
        assert_eq!(lines[200], "Z");
        let lines = wrap_lines(&format!("{}\n\n\n\nZ", vec!["a"; 199].join("\n")), 40.0, fit, 200);
        assert_eq!((lines.len(), lines[199].as_str(), lines[200].as_str()), (201, "", "Z"), "blank lines before the limit stay");
        let lines = wrap_lines(&format!("{}\n\u{a0}\n\u{202f}\u{a0}\nZ", vec!["a"; 200].join("\n")), 40.0, fit, 200);
        assert_eq!(lines.last().map(String::as_str), Some("Z"), "a line of no-break spaces is blank too");
        for tail in ["\n", "\n\n\n", "\n\u{a0}"] {
            let blank = format!("{}{tail}", vec!["a"; 200].join("\n"));
            assert_eq!(wrap_lines(&blank, 40.0, fit, 200).len(), 200, "nothing with text past it: {tail:?}");
        }
    }

    /// A long run of no-break spaces past the limit is skipped, not measured piece by piece,
    /// whether it starts past the limit or on its last line (#2346).
    #[test]
    fn blank_text_past_the_limit_is_not_measured() {
        let run = "\u{a0}".repeat(1_000_000);
        for (before, lines) in [(200, 201), (199, 201)] {
            let measured = std::cell::Cell::new(0usize);
            let text = format!("{}\n{run}\nZ", vec!["a"; before].join("\n"));
            let out = wrap_lines(
                &text,
                40.0,
                |t| {
                    measured.set(measured.get() + t.chars().count());
                    width_mm(t, 7.0, false)
                },
                200,
            );
            assert_eq!((out.len(), out.last().map(String::as_str)), (lines, Some("Z")), "{before} lines before the run");
            assert!(measured.get() < 10_000, "{} letters measured with {before} lines before the run", measured.get());
        }
    }

    /// A no-break space keeps its words on one line and is kept (#2346); an ordinary space there
    /// breaks the line.
    #[test]
    fn a_no_break_space_keeps_its_words_together() {
        let fit = |t: &str| width_mm(t, 7.0, false);
        let w = fit("population 10");
        assert_eq!(wrap_with("population 10 km", w, fit), ["population 10", "km"]);
        assert_eq!(wrap_with("population 10\u{a0}km", w, fit), ["population", "10\u{a0}km"]);
        assert_eq!(wrap_with("Fig.\u{202f}1 shows", fit("Fig.\u{202f}1 shows"), fit), ["Fig.\u{202f}1 shows"]);
    }

    /// A long word costs measures of about its own length, not of the rest of the word for each
    /// piece, even in a box narrower than one of its letters (#2346: a layout text's box can be).
    #[test]
    fn a_long_word_in_a_narrow_box_measures_little() {
        let word = "x".repeat(5000);
        for w in [0.5, 4.0, 40.0] {
            let measured = std::cell::Cell::new(0usize);
            let lines = wrap_lines(
                &word,
                w,
                |t| {
                    measured.set(measured.get() + t.chars().count());
                    width_mm(t, 7.0, false)
                },
                usize::MAX,
            );
            assert_eq!(lines.concat(), word, "nothing lost at {w} mm");
            assert!(lines.iter().all(|l| l.chars().count() == 1 || width_mm(l, 7.0, false) <= w), "every piece fits at {w} mm");
            assert!(measured.get() < 20 * word.len(), "{} letters measured at {w} mm", measured.get());
        }
    }

    #[test]
    fn flows_onto_pages_with_repeated_column_headings() {
        let d = doc(120);
        let pages = paginate(&d);
        assert!(pages.len() >= 3, "{} pages", pages.len());
        // Every page that holds rows starts with the column headings.
        for p in &pages {
            let Page::Flow(items) = p else { panic!() };
            let first_row = items.iter().position(|i| matches!(d.blocks[i.block], Block::Row(_)));
            if let Some(r) = first_row {
                assert!(items[..r].iter().any(|i| matches!(d.blocks[i.block], Block::Columns(_))));
            }
            // Nothing runs into the footer.
            assert!(items.iter().all(|i| i.y + i.h <= d.height - MARGIN - FOOTER + 1e-6));
        }
        // The long text was split across pages, with every word kept.
        let words: usize = pages
            .iter()
            .flat_map(|p| if let Page::Flow(items) = p { items.clone() } else { Vec::new() })
            .filter(|i| matches!(d.blocks[i.block], Block::Text(_)))
            .flat_map(|i| i.lines)
            .map(|l| l.split_whitespace().count())
            .sum();
        assert_eq!(words, 3000);
        let (pm, w, _) = draw_page(&d, &pages, 0, 72.0, &[], &mut []).unwrap();
        assert_eq!(w, 215.9);
        assert!(pm.pixels().iter().any(|p| p.red() < 100), "the page has text");
        assert!(draw_page(&d, &pages, 10_000, 72.0, &[], &mut []).is_err());
    }

    #[test]
    fn a_cancelled_run_stops_paginating() {
        struct Stopped;
        impl rustgis_data::progress::Probe for Stopped {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let d = doc(5000);
        assert!(paginate(&d).len() > 10);
        let _stopped = rustgis_data::progress::install(Some(std::sync::Arc::new(Stopped)));
        // (A report always has a page.)
        assert!(matches!(paginate(&d).as_slice(), [Page::Flow(placed)] if placed.is_empty()));
    }

    #[test]
    fn hostile_docs_stay_bounded() {
        let d = Doc { title: String::new(), width: f64::NAN, height: -5.0, blocks: vec![Block::Text("x".into()); 50] };
        let pages = paginate(&d);
        assert!(!pages.is_empty() && pages.len() <= MAX_PAGES);
        let d = Doc { title: "Empty".into(), width: 100.0, height: 100.0, blocks: Vec::new() };
        assert_eq!(paginate(&d).len(), 1);
        assert!(draw_page(&d, &paginate(&d), 0, 1e9, &[], &mut []).is_ok());
    }

    #[test]
    fn long_statistics_and_attachments_split_between_pages() {
        let blocks = vec![
            Block::Stats((0..120).map(|i| format!("Sum of f{i}: {i}")).collect()),
            Block::Attachments((0..90).map(|i| format!("file{i}.pdf")).collect()),
        ];
        let d = Doc { title: "Long".into(), width: 150.0, height: 120.0, blocks };
        let pages = paginate(&d);
        assert!(pages.len() > 3);
        let mut lines = 0;
        for p in &pages {
            let Page::Flow(items) = p else { panic!() };
            assert!(items.iter().all(|i| i.y + i.h <= d.height - MARGIN - FOOTER + 1e-6), "nothing runs into the footer");
            lines += items.iter().map(|i| i.lines.len()).sum::<usize>();
        }
        assert_eq!(lines, 120 + 91, "every statistic, the heading and every attachment");
    }

    #[test]
    fn headings_stay_with_their_rows_and_tall_blocks_fit() {
        // Rows fill the page until a heading would land at its bottom.
        let mut blocks: Vec<Block> = (0..39).map(|i| Block::Row(vec![format!("r{i}")])).collect();
        blocks.push(Block::Heading { level: 0, text: "Group".into() });
        blocks.push(Block::Columns(vec!["name".into()]));
        blocks.push(Block::Row(vec!["first".into()]));
        blocks.push(Block::Chart { title: "Big".into(), bars: (0..25).map(|i| (format!("b{i}"), i as f64)).collect() });
        blocks.push(Block::Text("x".repeat(400)));
        let d = Doc { title: "T".into(), width: 150.0, height: 220.0, blocks };
        let pages = paginate(&d);
        for p in &pages {
            let Page::Flow(items) = p else { panic!() };
            // A heading is never the last thing on a page.
            if let Some(last) = items.last() {
                assert!(!matches!(d.blocks[last.block], Block::Heading { .. } | Block::Columns(_)));
            }
            assert!(items.iter().all(|i| i.y + i.h <= d.height - MARGIN - FOOTER + 1e-6), "nothing runs into the footer");
        }
        // The long word was broken into lines no wider than the page.
        let text_lines: Vec<String> = pages
            .iter()
            .flat_map(|p| if let Page::Flow(items) = p { items.clone() } else { Vec::new() })
            .filter(|i| matches!(d.blocks[i.block], Block::Text(_)))
            .flat_map(|i| i.lines)
            .collect();
        assert!(text_lines.len() > 1 && text_lines.iter().all(|l| width_mm(l, 9.0, false) <= 150.0 - 2.0 * MARGIN + 1e-6));
        assert_eq!(text_lines.concat().len(), 400);
    }

    #[test]
    fn flow_canvas_lowered_to_budget_stays_within_max_pixels() {
        let d = Doc { title: "Budget".into(), width: 300.0, height: 598.0, blocks: Vec::new() };
        let pages = paginate(&d);
        let k = flow_scale(&d, 600.0);
        let (pw, ph) = flow_pixels(&d, 600.0, k);
        let pixels = f64::from(pw) * f64::from(ph);
        assert!(pixels <= MAX_PIXELS, "{pw} × {ph} = {pixels} > {MAX_PIXELS}");
        let notice = page_scale_notice(&d, &pages, 0, 600.0, &[], &[], "PNG").unwrap();
        assert!(notice.contains(&format!("{pw} × {ph} pixels")), "{notice}");

        // Requested dimensions within budget round normally instead of truncating.
        let small = Doc { title: "Small".into(), width: 100.0, height: 100.0, blocks: Vec::new() };
        let small_k = flow_scale(&small, 96.0);
        assert_eq!(flow_pixels(&small, 96.0, small_k), (378, 378));

        // Requested-scale rounding that would cross MAX_PIXELS falls back to floored dimensions:
        // (N + 0.5) * (N - 0.5) = MAX_PIXELS - 0.25, while round(N + 0.5) * round(N - 0.5) = MAX_PIXELS + N.
        let side = MAX_PIXELS.sqrt();
        let edge = Doc { title: "Edge".into(), width: (side + 0.5) / 10.0, height: (side - 0.5) / 10.0, blocks: Vec::new() };
        let edge_k = flow_scale(&edge, 254.0);
        assert_eq!(edge_k, 10.0);
        let (ew, eh) = flow_pixels(&edge, 254.0, edge_k);
        assert!(f64::from(ew) * f64::from(eh) <= MAX_PIXELS, "{ew} × {eh}");
        assert_eq!((ew, eh), (side as u32, (side - 1.0) as u32));

        #[cfg(not(target_arch = "wasm32"))]
        {
            let rect = Doc { title: "RectEdge".into(), width: 500.05, height: 1999.8, blocks: Vec::new() };
            let rect_k = flow_scale(&rect, 254.0);
            assert_eq!(rect_k, 10.0);
            let (rw, rh) = flow_pixels(&rect, 254.0, rect_k);
            assert!(f64::from(rw) * f64::from(rh) <= MAX_PIXELS, "{rw} × {rh}");
            assert_eq!((rw, rh), (5000, 19998));
        }
    }

    #[test]
    fn flow_page_allocation_failure_is_an_error() {
        let d = Doc { title: "Fail".into(), width: 20.0, height: 20.0, blocks: Vec::new() };
        let pages = paginate(&d);
        let k = flow_scale(&d, 96.0);
        let (pw, ph) = flow_pixels(&d, 96.0, k);
        crate::canvas::FAIL_SIDE.set(Some((pw, ph)));
        let raster = draw_page(&d, &pages, 0, 96.0, &[], &mut []);
        let vector = pdf_page(&d, &pages, 0, 96.0, &[], &mut []);
        crate::canvas::FAIL_SIDE.set(None);
        assert_eq!(raster.err().as_deref(), Some("the page is too large to draw"));
        assert_eq!(vector.err().as_deref(), Some("the page is too large to draw"));
    }
}
