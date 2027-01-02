//! Text for exported images: label rasterisation (with halos) and the scale bar.

use std::sync::OnceLock;

use ab_glyph::{Font, FontRef, GlyphId, OutlineCurve, PxScale, ScaleFont, VariableFont};
use tiny_skia::{Paint, Pixmap, Rect, Transform};

use crate::fonts::CjkRegion;
use crate::{Canvas, PlacedLabel, View};
use rustgis_map::Rgba;
use rustgis_map::layout::TextAlign;

mod widths;

fn font(bold: bool) -> Option<&'static FontRef<'static>> {
    static R: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    static B: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    let f = crate::fonts::ui_fonts();
    if bold {
        B.get_or_init(|| {
            let mut face = FontRef::try_from_slice(&f.semibold).ok()?;
            // Heavier where the face is variable (macOS's system font, #591); static ones ignore it.
            face.set_variation(b"wght", crate::fonts::SEMIBOLD_WEIGHT);
            Some(face)
        })
        .as_ref()
    } else {
        R.get_or_init(|| FontRef::try_from_slice(&f.regular).ok()).as_ref()
    }
}

/// The family and style a line is drawn in: a layout text's serif (#517), with its bold and
/// italic, or the label font's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Face {
    pub bold: bool,
    pub italic: bool,
    /// The installed serif; the sans where there is none.
    pub serif: bool,
    /// An installed family, by its place in [`crate::families::installed`] (a label's named
    /// font); the serif or sans where it can't be drawn.
    pub family: Option<u16>,
}

/// The installed serif's faces, parsed once: (regular, bold, italic, bold italic).
type SerifFaces = (FontRef<'static>, Option<FontRef<'static>>, Option<FontRef<'static>>, Option<FontRef<'static>>);

/// The weight a serif's bold faces are drawn at where the file is a variable font (a variable
/// Noto Serif is one file for every weight); static faces ignore it.
const SERIF_BOLD_WEIGHT: f32 = 700.0;

fn serif() -> Option<&'static SerifFaces> {
    static S: OnceLock<Option<SerifFaces>> = OnceLock::new();
    S.get_or_init(|| {
        let f = crate::fonts::serif_fonts()?;
        let parse = |b: Option<&'static [u8]>| b.and_then(|b| FontRef::try_from_slice(b).ok());
        let heavy = |b: Option<&'static [u8]>| {
            let mut face = parse(b)?;
            face.set_variation(b"wght", SERIF_BOLD_WEIGHT);
            Some(face)
        };
        // A variable family's bold faces are its regular and italic bytes parsed again (a
        // `FontRef` only borrows them), drawn at the bold weight.
        let (bold, bold_italic) =
            if f.variable { (Some(f.regular.as_slice()), f.italic.as_deref()) } else { (f.bold.as_deref(), f.bold_italic.as_deref()) };
        Some((FontRef::try_from_slice(&f.regular).ok()?, heavy(bold), parse(f.italic.as_deref()), heavy(bold_italic)))
    })
    .as_ref()
}

/// The face `face` is drawn in from `serif`'s faces, and whether it is slanted by hand: a real
/// italic face where the family has one (bold italic, else italic), else the bold or regular
/// slanted, as the sans always is. Without a serif, the label font.
fn face_in(face: Face, serif: Option<&'static SerifFaces>) -> Option<(&'static FontRef<'static>, bool)> {
    let Some((regular, bold, italic, bold_italic)) = serif.filter(|_| face.serif) else {
        return font(face.bold).map(|f| (f, face.italic));
    };
    let upright = if face.bold { bold.as_ref().unwrap_or(regular) } else { regular };
    let real_italic = if face.bold { bold_italic.as_ref() } else { italic.as_ref() };
    Some(match real_italic.filter(|_| face.italic) {
        Some(f) => (f, false),
        None => (upright, face.italic),
    })
}

fn face_font(face: Face) -> Option<(&'static FontRef<'static>, bool)> {
    let named = face.family.and_then(|i| crate::families::installed().get(usize::from(i)));
    named.and_then(|fam| family_font(fam, face)).or_else(|| face_in(face, serif()))
}

/// The face of an installed family that draws `face`'s weight and slope, parsed once and kept,
/// and whether it is slanted by hand (the family has no italic face): see
/// [`crate::families::pick`]. `None` when its file can't be read.
fn family_font(fam: &crate::families::Family, face: Face) -> Option<(&'static FontRef<'static>, bool)> {
    type Parsed = std::collections::HashMap<(std::path::PathBuf, u32, bool), Option<&'static FontRef<'static>>>;
    static PARSED: OnceLock<std::sync::Mutex<Parsed>> = OnceLock::new();
    let (installed, slanted) = crate::families::pick(fam, face.bold, face.italic)?;
    let heavier = crate::families::heavier(installed, face.bold);
    let key = (installed.path.clone(), installed.index, heavier);
    let lock = PARSED.get_or_init(Default::default);
    if let Some(f) = lock.lock().ok()?.get(&key) {
        return f.map(|f| (f, slanted));
    }
    // Read and parsed with the lock let go: a file can be 48 MB, and other text is drawn meanwhile.
    let read = crate::families::bytes(installed).and_then(|b| FontRef::try_from_slice_and_index(b, installed.index).ok());
    let mut parsed = lock.lock().ok()?;
    // Another thread parsed it meanwhile: its face is the one kept.
    if let Some(f) = parsed.get(&key) {
        return f.map(|f| (f, slanted));
    }
    let f = read.map(|mut f| {
        if heavier {
            f.set_variation(b"wght", crate::families::BOLD_WEIGHT);
        }
        &*Box::leak(Box::new(f))
    });
    parsed.insert(key, f);
    f.map(|f| (f, slanted))
}

/// The label font's regular face.
#[cfg(test)]
pub(crate) fn label_font() -> Option<&'static FontRef<'static>> {
    font(false)
}

/// The regular face of the installed family `name` a character marker draws in, and whether that
/// is final: `None` and `false` while the families are still being indexed (see
/// [`crate::families::find_ready`]), `None` and `true` for a family this machine lacks (or none).
pub(crate) fn marker_font(name: &str) -> (Option<&'static FontRef<'static>>, bool) {
    if name.trim().is_empty() {
        return (None, true);
    }
    let Some(families) = crate::families::available() else { return (None, false) };
    let named = crate::families::find_ready(name).and_then(|i| families.get(usize::from(i)));
    (named.and_then(|fam| family_font(fam, Face::default())).map(|(f, _)| f), true)
}

/// The label font of `face`'s weight, for the characters `f` lacks: `None` when `f` is it.
fn sans_beside(f: &'static FontRef<'static>, face: Face) -> Option<&'static FontRef<'static>> {
    font(face.bold).filter(|s| !std::ptr::eq(*s, f))
}

/// Whether a glyph drawn from `g` leans: the whole line does when its face is slanted by hand
/// (`slanted`), and in a real italic face `f` a glyph taken from another face (the sans or a
/// CJK face, for a character the italic lacks) is slanted to match it.
fn leans(face: Face, f: &FontRef<'static>, slanted: bool, g: &FontRef<'static>) -> bool {
    slanted || (face.italic && !std::ptr::eq(f, g))
}

/// The scale that draws `f` with an em `px` pixels tall, as CSS sizes a font and the map view
/// (egui) draws it. (ab_glyph's own pixel scale is the height from descender to ascender,
/// a good third more than the em in most faces.)
fn em(f: &FontRef, px: f32) -> PxScale {
    let (h, upm) = (f.height_unscaled(), f.units_per_em().unwrap_or(0.0));
    let k = if h.is_finite() && upm.is_finite() && h > 0.0 && upm > 0.0 { h / upm } else { 1.0 };
    PxScale::from(px * k)
}

/// Characters that never need a glyph: spaces, controls, zero-width joiners, variation selectors,
/// soft hyphens.
pub(crate) fn invisible(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{E0100}'..='\u{E01EF}')
}

/// Parses an installed regional face once, independently of downloaded coverage.
fn installed_cjk(region: CjkRegion) -> Option<&'static FontRef<'static>> {
    static FACES: [OnceLock<Option<FontRef<'static>>>; 4] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    // A test can run in a process of its own with no installed face, as in the browser, so the
    // downloaded faces are tested alike whatever fonts the machine has.
    let none_installed = cfg!(test) && std::env::var_os("RUSTGIS_TEST_NO_INSTALLED_CJK").is_some();
    if none_installed {
        None
    } else {
        // Once a face is parsed it is cached. Until then a temporary `None` (the Linux CJK root
        // scan running in the background) is not cached, so the lookup runs again on the next call.
        if let Some(face) = FACES.get(cjk_slot(region)).and_then(OnceLock::get) {
            return face.as_ref();
        }
        let data = crate::fonts::cjk_font(region)?;
        FACES.get(cjk_slot(region))?.get_or_init(|| parse_cjk(data)).as_ref()
    }
}

/// The CJK face the web app downloaded for `region`, parsed once it's there.
fn downloaded_cjk(region: CjkRegion) -> Option<&'static FontRef<'static>> {
    static DOWNLOADED: [OnceLock<Option<FontRef<'static>>>; 4] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let downloaded = crate::fonts::downloaded_cjk_font(region)?;
    DOWNLOADED.get(cjk_slot(region))?.get_or_init(|| parse_cjk(downloaded)).as_ref()
}

fn cjk_slot(region: CjkRegion) -> usize {
    match region {
        CjkRegion::SimplifiedChinese => 0,
        CjkRegion::Japanese => 1,
        CjkRegion::Korean => 2,
        CjkRegion::TraditionalChinese => 3,
    }
}

fn parse_cjk((bytes, index): &'static (Vec<u8>, u32)) -> Option<FontRef<'static>> {
    FontRef::try_from_slice_and_index(bytes, *index).ok()
}

/// The CJK faces to try for `c`, the region whose glyph style suits it first: Hangul looks for a
/// Korean face, kana for a Japanese one, everything else (Han ideographs) for Simplified Chinese.
/// Traditional Chinese comes last: on the desktop it is tried only for a character no other face
/// has, so what draws each character there doesn't change, and in the browser it is the face a
/// Traditional Chinese interface downloads.
fn cjk_order(c: char) -> [CjkRegion; 4] {
    use crate::fonts::CjkScript;
    use CjkRegion::{Japanese as Jp, Korean as Kr, SimplifiedChinese as Sc, TraditionalChinese as Tc};
    match CjkScript::of(c) {
        Some(CjkScript::Hangul) => [Kr, Sc, Jp, Tc],
        Some(CjkScript::Kana) => [Jp, Sc, Kr, Tc],
        _ => [Sc, Jp, Kr, Tc],
    }
}

/// Parses the requested script source lazily, sharing its bytes. Check for a late download
/// before touching its parsed slot, so an early miss is not cached forever.
fn script_face(script: crate::fonts::ScriptFont, downloaded: bool) -> Option<&'static FontRef<'static>> {
    use crate::fonts::ScriptFont;
    let slot = match script {
        ScriptFont::Latin => 0,
        ScriptFont::Arabic => 1,
        ScriptFont::Bengali => 2,
        ScriptFont::Lao => 3,
        ScriptFont::Cjk(_) => return None,
    };
    static DOWNLOADED: [OnceLock<Option<FontRef<'static>>>; 4] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    static INSTALLED: [OnceLock<Option<FontRef<'static>>>; 4] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let parse = |data: &'static (Vec<u8>, u32)| FontRef::try_from_slice_and_index(&data.0, data.1).ok();
    if downloaded {
        let data = crate::fonts::downloaded_script_font(script)?;
        return DOWNLOADED.get(slot)?.get_or_init(|| parse(data)).as_ref();
    }
    if cfg!(test) && std::env::var_os("RUSTGIS_TEST_NO_INSTALLED_CJK").is_some() {
        return None;
    }
    INSTALLED.get(slot)?.get_or_init(|| crate::fonts::script_font(script).and_then(parse)).as_ref()
}

/// The bundled Hack face supplies the same last-resort Georgian and symbol coverage as the UI.
fn bundled_fallback() -> Option<&'static FontRef<'static>> {
    static HACK: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    HACK.get_or_init(|| FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).ok()).as_ref()
}

/// The shared label fallback used by character markers as well as text and exported glyph runs.
pub(crate) fn marker_fallback(c: char) -> Option<(&'static FontRef<'static>, GlyphId)> {
    let face = font(false)?;
    let found = glyph(c, face, None);
    if found.is_none() && !invisible(c) {
        crate::fonts::note_missing_script(c);
    }
    found
}

/// The face and glyph that draw `c`: `f` when it has the glyph, else `sans` (the label font a
/// serif text falls back to), then the downloaded and installed non-CJK script faces, bundled
/// Hack and regional CJK faces. `None` when nothing covers it, so no missing-glyph box is drawn.
///
/// Every character the label font and `sans` lack but kana and Hangul (ideographs above all) tries
/// the downloaded face the web app prefers first ([`crate::fonts::prefer_downloaded_cjk`]), so
/// ideographs take its interface's regional forms.
fn glyph(c: char, f: &'static FontRef<'static>, sans: Option<&'static FontRef<'static>>) -> Option<(&'static FontRef<'static>, GlyphId)> {
    glyph_with_script_faces(c, f, sans, script_face)
}

/// Uses the same glyph selection with downloaded and installed script sources supplied lazily.
fn glyph_with_script_faces(
    c: char,
    f: &'static FontRef<'static>,
    sans: Option<&'static FontRef<'static>>,
    script_face_from: impl Fn(crate::fonts::ScriptFont, bool) -> Option<&'static FontRef<'static>>,
) -> Option<(&'static FontRef<'static>, GlyphId)> {
    use crate::fonts::CjkScript;
    let id = f.glyph_id(c);
    if id.0 != 0 || invisible(c) {
        return (id.0 != 0).then_some((f, id));
    }
    if let Some(s) = sans {
        let id = s.glyph_id(c);
        if id.0 != 0 {
            return Some((s, id));
        }
    }
    if let Some(script) = crate::fonts::ScriptFont::of(c).filter(|s| !matches!(s, crate::fonts::ScriptFont::Cjk(_))) {
        for downloaded in [true, false] {
            if let Some(face) = script_face_from(script, downloaded) {
                let id = face.glyph_id(c);
                if id.0 != 0 {
                    return Some((face, id));
                }
            }
        }
    }
    if let Some(face) = bundled_fallback() {
        let id = face.glyph_id(c);
        if id.0 != 0 {
            return Some((face, id));
        }
    }
    let not_kana_or_hangul = !matches!(CjkScript::of(c), Some(CjkScript::Kana | CjkScript::Hangul));
    let preferred = not_kana_or_hangul.then(crate::fonts::preferred_downloaded_cjk).flatten().and_then(downloaded_cjk);
    cjk_glyph(c, preferred, |region| [installed_cjk(region), downloaded_cjk(region)])
}

/// Chooses a regional CJK glyph, retaining the preferred downloaded face for Han text.
fn cjk_glyph(
    c: char,
    preferred: Option<&'static FontRef<'static>>,
    candidates: impl Fn(CjkRegion) -> [Option<&'static FontRef<'static>>; 2],
) -> Option<(&'static FontRef<'static>, GlyphId)> {
    preferred.into_iter().chain(cjk_order(c).into_iter().flat_map(|region| candidates(region).into_iter().flatten())).find_map(|f| {
        let id = f.glyph_id(c);
        (id.0 != 0).then_some((f, id))
    })
}

/// Whether the label fonts (`bold` or regular, with the installed CJK fallbacks) have a glyph for
/// every character of `text`, invisible characters aside.
pub fn covers(text: &str, bold: bool) -> bool {
    check_coverage(text, bold, true)
}

/// Probes the current font stack without recording another missing-font request. Useful when
/// rechecking a report from the previous frame after a font may have arrived.
pub fn covers_quietly(text: &str, bold: bool) -> bool {
    check_coverage(text, bold, false)
}

/// Tile/text output records missing scripts; status rechecks use the same selection silently.
fn check_coverage(text: &str, bold: bool, note: bool) -> bool {
    let Some(f) = font(bold) else { return true };
    text.chars().all(|c| {
        let covered = invisible(c) || glyph(c, f, None).is_some();
        if !covered && note {
            crate::fonts::note_missing_script(c);
        }
        covered
    })
}

/// Lays out `text` at `px` pixels in `face` (with `sans` for the characters it lacks, as
/// [`glyph`] takes them): each drawable glyph with its face, pen position (from 0) and character,
/// and the total advance. Characters no font covers are left out.
fn shape(
    text: &str,
    px: f32,
    face: &'static FontRef<'static>,
    sans: Option<&'static FontRef<'static>>,
) -> (Vec<(&'static FontRef<'static>, GlyphId, f32, char)>, f32, Vec<char>) {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    let mut x = 0.0;
    let mut prev: Option<(&'static FontRef<'static>, GlyphId)> = None;
    for ch in text.chars().take(MAX_LINE_CHARS) {
        let Some((f, id)) = glyph(ch, face, sans) else {
            // Left out. A CJK character is noted, so the web app downloads a face for it; an
            // invisible one (the ideographic space) draws nothing and needs none.
            if !invisible(ch) {
                crate::fonts::note_missing_script(ch);
                missing.push(ch);
            }
            continue;
        };
        let sf = f.as_scaled(em(f, px));
        if let Some((pf, pid)) = prev
            && std::ptr::eq(pf, f)
        {
            x += sf.kern(pid, id);
        }
        out.push((f, id, x, ch));
        x += sf.h_advance(id);
        prev = Some((f, id));
    }
    (out, x, missing)
}

/// Most characters a line draws.
pub(crate) const MAX_LINE_CHARS: usize = 500;

/// Most lines a label draws: its text comes from files and attributes.
const MAX_LINES: usize = 200;

/// The lines of a label, split as the map view splits them (#577): at each `\n`, a trailing one
/// making an empty last line. Lines past [`MAX_LINES`] are left out (measured and drawn alike).
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').take(MAX_LINES)
}

/// How many lines a label draws.
pub fn line_count(text: &str) -> usize {
    lines(text).count()
}

/// Text width in points at `size` (font px ≈ size × 1.33 for point sizes), drawn on one line.
/// Repeated measurements share a bounded retention cache; fonts are discovered once per process.
/// Long strings and non-finite sizes keep the uncached behavior, including its glyph limit.
pub fn measure(text: &str, size: f32, bold: bool) -> f32 {
    // Keyed by the faces handed over at run time too: a width measured before a downloaded CJK
    // face arrived left its characters out.
    static WIDTHS: OnceLock<widths::Cache<(bool, u32)>> = OnceLock::new();
    let key = (bold, crate::fonts::font_generation());
    WIDTHS.get_or_init(widths::Cache::default).measure(text, size, key, || measure_uncached(text, size, bold))
}

/// The original measurement, including em scaling, font fallbacks and the missing-font estimate.
/// Cache misses call this outside the cache lock; no glyphs or font faces are retained by the cache.
fn measure_uncached(text: &str, size: f32, bold: bool) -> f32 {
    let Some(f) = font(bold) else {
        return text.chars().count() as f32 * size * 0.6;
    };
    shape(text, size * 1.33, f, None).1
}

/// [`measure`] in `face`: a label in a named family is as wide as that family draws it.
pub fn measure_in(text: &str, size: f32, face: Face) -> f32 {
    if face.family.is_none() && !face.serif {
        return measure(text, size, face.bold);
    }
    // Labels in a named family are measured as often as those in the label font (every feature,
    // every frame), so they share its retention, keyed by the whole face.
    static WIDTHS: OnceLock<widths::Cache<(bool, bool, bool, Option<u16>, u32)>> = OnceLock::new();
    let key = (face.bold, face.italic, face.serif, face.family, crate::fonts::font_generation());
    WIDTHS.get_or_init(widths::Cache::default).measure(text, size, key, || {
        let Some((f, _)) = face_font(face) else {
            return text.chars().count() as f32 * size * 0.6;
        };
        shape(text, size * 1.33, f, sans_beside(f, face)).1
    })
}

/// How wide `text` is on one line at `size` with `spacing` points between letters, in points.
fn spaced_width(text: &str, size: f32, bold: bool, spacing: f32) -> f32 {
    let w = measure(text, size, bold);
    if spacing == 0.0 {
        return w;
    }
    (w + spacing * 1.33 * text.chars().count().saturating_sub(1) as f32).max(0.0)
}

/// A line of a label broken into lines about `max_w` points wide, as MapLibre wraps a label to
/// `text-max-width`: at spaces, and after a hyphen, dash, slash or the like; the lines balanced
/// (each near the same width) rather than filled, and a word longer than that a line of its
/// own. A line that fits, or can't be broken, is kept as it is.
pub fn wrap(line: &str, size: f32, bold: bool, spacing: f32, max_w: f32) -> Vec<String> {
    // The pieces a line may break after: each with whether a space followed it.
    let mut pieces: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    for c in line.chars().take(2000) {
        if c == ' ' {
            if !cur.is_empty() {
                pieces.push((std::mem::take(&mut cur), true));
            } else if let Some(last) = pieces.last_mut() {
                // A space after a piece that ended at a dash or "&".
                last.1 = true;
            }
            continue;
        }
        cur.push(c);
        if matches!(c, '-' | '/' | '&' | '+' | ')' | '\u{AD}' | '\u{B7}' | '\u{200B}' | '\u{2010}' | '\u{2013}') {
            pieces.push((std::mem::take(&mut cur), false));
        }
    }
    if !cur.is_empty() {
        pieces.push((cur, true));
    }
    let width = |s: &str| spaced_width(s, size, bold, spacing);
    let total = width(line);
    if pieces.len() < 2 || !(max_w.is_finite() && max_w > 0.0) || total <= max_w {
        return vec![line.to_string()];
    }
    // As many lines as the width takes, each aiming at an equal share of it.
    let n = (total / max_w).ceil().max(1.0);
    let target = total / n;
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut spaced = false;
    for (piece, space_after) in pieces {
        if cur.is_empty() {
            cur = piece;
            spaced = space_after;
            continue;
        }
        let longer = if spaced { format!("{cur} {piece}") } else { format!("{cur}{piece}") };
        let (now, then) = (width(&cur), width(&longer));
        // The piece goes on this line if that brings it nearer the target (and no wider than
        // the most a line may be), else it starts the next.
        if then <= target || (then <= max_w.max(target) && (then - target).abs() <= (now - target).abs()) {
            cur = longer;
        } else {
            out.push(std::mem::take(&mut cur));
            cur = piece;
        }
        spaced = space_after;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The distance between a label's lines in points, as [`draw`] sets them: 1.25 × the font's
/// pixel size, as a layout's text.
pub fn line_pitch(size: f32) -> f32 {
    size * 1.33 * 1.25
}

/// A label's height in points, for its collision box: one line as labels have always taken, and
/// a line pitch more for each further line.
pub fn block_height(text: &str, size: f32) -> f32 {
    size * 1.25 + line_count(text).saturating_sub(1) as f32 * line_pitch(size)
}

/// Whether a label is slanted or letter-spaced (a text graphic's, #535), or in a named family,
/// drawn with [`styled_at`].
fn styled(l: &PlacedLabel) -> bool {
    l.italic || l.spacing != 0.0 || l.font.is_some()
}

/// How far (pixels, its text `px` pixels high) a bold label is drawn a second time to its right:
/// none unless it is bold in the interface fonts and they have no heavier face
/// ([`crate::fonts::bold_is_synthetic`]); an installed family's own faces are drawn as they are.
pub fn thickening(l: &PlacedLabel, px: f32) -> f32 {
    if !l.bold || !crate::fonts::bold_is_synthetic() {
        return 0.0;
    }
    // An export resolves the same named face that it draws. An unreadable face uses the
    // interface fallback, just like a label without a family. The UI uses its own font readiness
    // instead, so deciding an additional strike never asks it to read or parse a font file.
    let named =
        l.font.and_then(|i| crate::families::installed_now()?.get(usize::from(i))).and_then(|family| family_font(family, label_face(l)));
    if named.is_none() { crate::fonts::bold_thickening(px) } else { 0.0 }
}

/// The face a label is drawn in.
pub fn label_face(l: &PlacedLabel) -> Face {
    Face { bold: l.bold, italic: l.italic, serif: false, family: l.font }
}

/// Distinct characters in `l`'s text that have no glyph in its font face or fallbacks, matching
/// [`draw_label_text`] without mutating global font-missing cues (#4992).
pub(crate) fn missing_glyphs_for_label(l: &PlacedLabel) -> Vec<char> {
    let face = label_face(l);
    let (f, sans) = if styled(l) {
        match face_font(face) {
            Some((f, _)) => (f, sans_beside(f, face)),
            None => return Vec::new(),
        }
    } else {
        match font(l.bold) {
            Some(f) => (f, None),
            None => return Vec::new(),
        }
    };
    let mut missing = Vec::new();
    let check_line = |text: &str, missing: &mut Vec<char>| {
        for ch in text.chars().take(500) {
            if !invisible(ch) && glyph(ch, f, sans).is_none() && !missing.contains(&ch) {
                missing.push(ch);
            }
        }
    };
    if !l.glyphs.is_empty() {
        for g in &l.glyphs {
            check_line(&g.text, &mut missing);
        }
    } else {
        for line in lines(&l.text) {
            check_line(line, &mut missing);
        }
    }
    missing
}

/// How wide a line of `l` is laid out, in pixels at `ppp`: its advance, and its letter spacing
/// between letters (not past the last), as the map view lays it out (#535), so a text is placed
/// alike on screen and in an export. A slant's overhang isn't counted, as it isn't there either.
fn line_width(l: &PlacedLabel, line: &str, ppp: f32) -> f32 {
    spaced_line_width(line, l.size, label_face(l), l.spacing, ppp)
}

/// [`line_width`] of a line of `size` in `face`, `spacing` points between its letters.
fn spaced_line_width(line: &str, size: f32, face: Face, spacing: f32, ppp: f32) -> f32 {
    let advance = measure_in(line, size, face) * ppp;
    if spacing == 0.0 {
        return advance;
    }
    let letters = letters_of(line, face);
    // Letters drawn tighter than their own width (the most negative spacing) don't make it less
    // than nothing.
    (advance + spacing * 1.33 * ppp * letters.saturating_sub(1) as f32).max(0.0)
}

/// How many glyphs a line is drawn with in `face` (letter spacing goes between them): shaped once
/// for each line and face, as a size doesn't change it, and kept while the lines kept are few.
/// Keyed by the faces handed over at run time too: a line shaped before a downloaded CJK face
/// arrived left its characters out.
fn letters_of(line: &str, face: Face) -> usize {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static KEPT: OnceLock<Mutex<HashMap<(String, Face, u32), usize>>> = OnceLock::new();
    let kept = KEPT.get_or_init(Mutex::default);
    let key = (line.to_string(), face, crate::fonts::font_generation());
    if let Some(n) = kept.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *n;
    }
    let n = match face_font(face) {
        Some((f, _)) => shape(line, 12.0, f, sans_beside(f, face)).0.len(),
        None => line.chars().count(),
    };
    let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= 4096 {
        kept.clear();
    }
    kept.insert(key, n);
    n
}

/// A label's width in points: its widest line, as [`draw`] lays its lines out (#577), `spacing`
/// points between the letters. Text drawn on one line (table cells, chart names…) is measured
/// with [`measure`].
pub fn spaced_block_width(text: &str, size: f32, face: Face, spacing: f32) -> f32 {
    lines(text).map(|line| spaced_line_width(line, size, face, spacing, 1.0)).fold(0.0, f32::max)
}

/// A label's width in points: its widest line as [`draw`] lays it out, its style included.
pub fn label_width(l: &PlacedLabel) -> f32 {
    lines(&l.text).map(|line| line_width(l, line, 1.0)).fold(0.0, f32::max)
}

/// The rectangle a label's background fills (points: [left, top, right, bottom], upright about
/// the label's centre): its text's block, as tall as its lines are drawn, grown by the padding;
/// none without a background that draws.
pub fn background_box(l: &PlacedLabel) -> Option<[f32; 4]> {
    let b = l.background.as_ref().filter(|b| b.draws() && l.glyphs.is_empty() && !l.text.is_empty())?;
    let w = label_width(l);
    let h = l.size * 1.33 * 1.2 + line_count(&l.text).saturating_sub(1) as f32 * line_pitch(l.size);
    let (px, py) = (b.padding[0] * 1.33, b.padding[1] * 1.33);
    let cx = l.center_x();
    let r = [cx - w / 2.0 - px, l.y - h / 2.0 - py, cx + w / 2.0 + px, l.y + h / 2.0 + py];
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// How far a label's background, its outline's outer half included, reaches past the box its
/// text collides with (points: across, and up and down), none without one: other labels keep off
/// it as off a halo.
pub fn background_reach(l: &PlacedLabel) -> [f32; 2] {
    let (Some([x0, y0, _, y1]), Some(b)) = (background_box(l), l.background.as_ref()) else { return [0.0; 2] };
    let outline = if b.stroke.is_some_and(|s| s.a() > 0) { b.stroke_width * 1.33 / 2.0 } else { 0.0 };
    let across = l.center_x() - label_width(l) / 2.0 - x0;
    let up_down = (y1 - y0) / 2.0 - block_height(&l.text, l.size) / 2.0;
    [across, up_down].map(|r| (r + outline).max(0.0))
}

/// Draws a label's background (logical coordinates, upright) at `ppp` pixels a point.
fn draw_background(pm: &mut Canvas, l: &PlacedLabel, ppp: f32) {
    let (Some(r), Some(b)) = (background_box(l), l.background.as_ref()) else { return };
    let [x0, y0, x1, y1] = r.map(|v| v * ppp);
    let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) else { return };
    let path = crate::layout::rounded_rect(rect, b.radius * 1.33 * ppp).unwrap_or_else(|| tiny_skia::PathBuilder::from_rect(rect));
    if let Some(f) = b.fill.filter(|f| f.a() > 0) {
        pm.fill_path(&path, &crate::paint(f, 1.0), tiny_skia::FillRule::Winding, Transform::identity(), None);
    }
    if let Some(c) = b.stroke.filter(|c| c.a() > 0 && b.stroke_width > 0.0) {
        let stroke = tiny_skia::Stroke { width: b.stroke_width * 1.33 * ppp, ..tiny_skia::Stroke::default() };
        pm.stroke_path(&path, &crate::paint(c, 1.0), &stroke, Transform::identity(), None);
    }
}

/// The selection frame [`draw`] puts round a label, in points: [left, top, right, bottom].
fn frame_box(l: &PlacedLabel) -> [f32; 4] {
    let (w, pad) = (label_width(l), 3.0);
    let h = l.size * 1.33 * 1.2 + line_count(&l.text).saturating_sub(1) as f32 * line_pitch(l.size);
    let cx = l.center_x();
    [cx - w / 2.0 - pad, l.y - h / 2.0 - pad, cx + w / 2.0 + pad, l.y + h / 2.0 + pad]
}

/// [`blend`] onto the canvas's map: on its pixels, moved by a padded canvas's pad
/// ([`Canvas::padded`]).
fn blend_on(pm: &mut Canvas, x: i32, y: i32, c: Rgba, cov: f32) {
    let pad = pm.pad();
    blend(pm.pixels(), x.saturating_add_unsigned(pad.left), y.saturating_add_unsigned(pad.top), c, cov);
}

fn blend(pm: &mut Pixmap, x: i32, y: i32, c: Rgba, cov: f32) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    if x < 0 || y < 0 || x >= w || y >= h || cov <= 0.0 {
        return;
    }
    let idx = (y * w + x) as usize;
    let data = pm.pixels_mut();
    let Some(px) = data.get_mut(idx) else { return };
    let a = (c.a() as f32 / 255.0) * cov.min(1.0);
    let inv = 1.0 - a;
    let r = (c.r() as f32 * a + px.red() as f32 * inv).round() as u8;
    let g = (c.g() as f32 * a + px.green() as f32 * inv).round() as u8;
    let b = (c.b() as f32 * a + px.blue() as f32 * inv).round() as u8;
    let al = ((a * 255.0) + px.alpha() as f32 * inv).round().min(255.0) as u8;
    if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(r.min(al), g.min(al), b.min(al), al) {
        *px = p;
    }
}

/// Draws one line of `text` in the label font, centred on (`cx`, `cy`) and moved by `offset`.
fn draw_text(pm: &mut Canvas, text: &str, cx: f32, cy: f32, px_size: f32, color: Rgba, bold: bool, offset: (f32, f32)) {
    let Some(f) = font(bold) else { return };
    let sf = f.as_scaled(em(f, px_size));
    let (glyphs, width, missing) = shape(text, px_size, f, None);
    crate::approximations::missing_glyphs(missing);
    let x0 = cx - width / 2.0 + offset.0;
    let base = cy + (sf.ascent() + sf.descent()) / 2.0 + offset.1;
    if pm.is_recording() {
        keep_glyphs(pm, &glyphs, (x0, base), px_size, 0.0, color, |_| false);
        return;
    }
    for (f, id, x, _) in glyphs {
        let g = id.with_scale_and_position(em(f, px_size), ab_glyph::point(x0 + x, base));
        if let Some(og) = f.outline_glyph(g) {
            let bb = og.px_bounds();
            og.draw(|gx, gy, cov| blend_on(pm, bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32, color, cov));
        }
    }
}

/// The slant of synthetic italics (the fonts have no italic face): tan 12°, as type designers
/// slant an oblique.
const SLANT: f32 = 0.2126;

/// The ink `text` draws at `px` in `face` with `spacing`, from the pen's start: its leftmost
/// and rightmost pixel offsets. With a negative spacing the letters can run backwards past the
/// pen, and a slant moves their tops right and their descenders left; (0, 0) when nothing draws.
pub fn styled_extent(text: &str, px: f32, face: Face, spacing: f32) -> (f32, f32) {
    styled_bounds(text, px, face, spacing).map_or((0.0, 0.0), |r| (r.left(), r.right()))
}

/// How far the pen moves drawing `text` at `px` in `face` with `spacing` pixels between letters,
/// as [`styled_at`] places its glyphs: where a glyph after them would start. 0 without a font.
pub(crate) fn styled_advance(text: &str, px: f32, face: Face, spacing: f32) -> f32 {
    let Some((f, _)) = face_font(face) else { return 0.0 };
    let (glyphs, x, _) = shape(text, px, f, sans_beside(f, face));
    x + spacing * glyphs.len() as f32
}

/// How far below its line's centre [`styled_at`] sets the baseline of a text at `px` in `face`:
/// two faces of a family may differ. 0 without a font.
pub(crate) fn styled_base(px: f32, face: Face) -> f32 {
    face_font(face).map_or(0.0, |(f, _)| {
        let sf = f.as_scaled(em(f, px));
        (sf.ascent() + sf.descent()) / 2.0
    })
}

/// How far apart, in pixels, two lines of text at `px` in `face` are for the descenders of one to
/// clear the accented capitals of the next: from the foot of its lowest letters to the top of its
/// highest, and a little room between them. An em without a font. The ink is measured once a
/// face, as its widths are, so a long legend can ask it for every row at every size it tries.
pub(crate) fn styled_clearance(px: f32, face: Face) -> f32 {
    /// Large, as bounds are whole pixels.
    const MEASURED: f32 = 1000.0;
    /// A pixel at 300 dpi for a legend's usual text: in many faces a cedilla or an accent reaches
    /// as far as any letter, and would meet the next line's.
    const CLEAR: f32 = 0.03;
    static INK: OnceLock<widths::Cache<(bool, bool, bool, Option<u16>, u32)>> = OnceLock::new();
    let key = (face.bold, face.italic, face.serif, face.family, crate::fonts::font_generation());
    let em = INK.get_or_init(widths::Cache::default).measure("ÂÅÉÇgjpqy", MEASURED, key, || {
        styled_bounds("ÂÅÉÇgjpqy", MEASURED, face, 0.0).map_or(1.0, |ink| ink.height() / MEASURED + CLEAR)
    });
    em * px
}

/// Ink bounds relative to the pen's start and the line's centre, measured as [`styled_at`]
/// draws it. Whitespace has no bounds; fallback glyphs, spacing and synthetic italics count.
pub(crate) fn styled_bounds(text: &str, px: f32, face: Face, spacing: f32) -> Option<Rect> {
    let (f, slanted) = face_font(face)?;
    let sf = f.as_scaled(em(f, px));
    let base = (sf.ascent() + sf.descent()) / 2.0;
    let (glyphs, _, _) = shape(text, px, f, sans_beside(f, face));
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
    for (i, (gf, id, x, _)) in glyphs.into_iter().enumerate() {
        // Measured as `styled_at` draws it.
        let italic = leans(face, f, slanted, gf);
        let g = id.with_scale_and_position(em(gf, px), ab_glyph::point(x + spacing * i as f32, base));
        let Some(og) = gf.outline_glyph(g) else { continue };
        let bb = og.px_bounds();
        let (lean_top, lean_bottom) = if italic { (SLANT * (base - bb.min.y), SLANT * (base - bb.max.y)) } else { (0.0, 0.0) };
        lo = lo.min(bb.min.x + lean_top.min(lean_bottom));
        hi = hi.max(bb.max.x + lean_top.max(lean_bottom) + if italic { 1.0 } else { 0.0 });
        top = top.min(bb.min.y);
        bottom = bottom.max(bb.max.y);
    }
    Rect::from_ltrb(lo, top, hi, bottom)
}

/// Small boxes along the outline of each glyph of a line, where [`styled_bounds`] measures them;
/// none for one that draws nothing.
fn outline_boxes(text: &str, px: f32, face: Face, spacing: f32) -> Vec<Vec<[f32; 4]>> {
    let Some((f, slanted)) = face_font(face) else { return Vec::new() };
    let sf = f.as_scaled(em(f, px));
    let base = (sf.ascent() + sf.descent()) / 2.0;
    let (glyphs, _, _) = shape(text, px, f, sans_beside(f, face));
    let outline = |(i, (gf, id, x, _)): (usize, (&'static FontRef<'static>, GlyphId, f32, _))| {
        let sf = gf.as_scaled(em(gf, px));
        let (h, v) = (sf.h_scale_factor(), sf.v_scale_factor());
        let lean = if leans(face, f, slanted, gf) { SLANT } else { 0.0 };
        let at = |p: ab_glyph::Point| [x + spacing * i as f32 + p.x * h + lean * p.y * v, base - p.y * v];
        // Each curve in three steps, which at a label's size stay within its ink.
        let piece = |c: &OutlineCurve, t: f32| {
            let mix = |a: [f32; 2], b: [f32; 2]| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            match *c {
                OutlineCurve::Line(a, b) => mix(at(a), at(b)),
                OutlineCurve::Quad(a, b, c) => mix(mix(at(a), at(b)), mix(at(b), at(c))),
                OutlineCurve::Cubic(a, b, c, d) => {
                    let (ab, bc, cd) = (mix(at(a), at(b)), mix(at(b), at(c)), mix(at(c), at(d)));
                    mix(mix(ab, bc), mix(bc, cd))
                }
            }
        };
        let boxes = |c: &OutlineCurve| {
            let p = [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0].map(|t| piece(c, t));
            [(p[0], p[1]), (p[1], p[2]), (p[2], p[3])].map(|(a, b)| crate::repel::extent(&[a[0], a[1], b[0], b[1]]))
        };
        gf.outline(id).map_or(Vec::new(), |o| o.curves.iter().flat_map(boxes).collect())
    };
    glyphs.into_iter().enumerate().map(outline).filter(|b| !b.is_empty()).collect()
}

/// Where a label's letters are drawn, for a line to end at (#4825): boxes in points from the
/// label's centre, upright, small ones along each letter's outline, and one between each two
/// letters and between its lines, so a line doesn't pass through a gap. A background that draws is
/// one box, short of its edge by the room a line leaves (or down to its middle), which so ends at it.
pub(crate) fn letter_boxes(l: &PlacedLabel) -> Vec<[f32; 4]> {
    let (cx, cy) = (l.center_x(), l.y);
    if let Some(b) = background_box(l) {
        let short = |k: usize| crate::label_line::LETTER_GAP.min((b[k + 2] - b[k]) / 2.0);
        let (dx, dy) = (short(0), short(1));
        return vec![[b[0] + dx - cx, b[1] + dy - cy, b[2] - dx - cx, b[3] - dy - cy]];
    }
    let px = l.size * 1.33;
    let bold = thickening(l, px);
    let mut out: Vec<[f32; 4]> = Vec::new();
    let mut above: Option<[f32; 4]> = None;
    for (line, left, width, y) in placed_lines(l, 1.0) {
        let by = [left - cx, y - cy];
        let first = out.len();
        let mut letters: Vec<[f32; 4]> = Vec::new();
        for mut ink in outline_boxes(line, px, label_face(l), l.spacing * 1.33) {
            // (A synthetic bold's second strike, to the right.)
            ink.iter_mut().for_each(|b| b[2] += bold);
            letters.extend(crate::boxes_extent(&ink).map(|b| crate::repel::moved(&b, by)));
            out.extend(ink.iter().map(|b| crate::repel::moved(b, by)));
        }
        if letters.is_empty() && width > 0.0 {
            // A space on a curve, or letters no font has: about the small letters' height.
            out.push(crate::repel::moved(&[0.0, -px * 0.2, width, px * 0.35], by));
        }
        out.extend(letters.windows(2).filter_map(|w| {
            let [a, b] = w else { return None };
            let (top, bottom) = (a[1].max(b[1]), a[3].min(b[3]));
            (a[2] < b[0]).then(|| [a[2], top.min(bottom), b[0], top.max(bottom)])
        }));
        let Some(all) = out.get(first..).and_then(crate::boxes_extent) else { continue };
        if let Some(up) = above.filter(|up| up[3] < all[1]) {
            out.push([up[0].min(all[0]), up[3], up[2].max(all[2]), all[1]]);
        }
        above = Some(all);
    }
    out
}

/// The extent of [`outline_boxes`]; none for a line that draws nothing. Kept while the lines kept
/// are few, as [`letters_of`] keeps its count: a label's is asked for several times as it is placed.
fn ink_extent(line: &str, px: f32, face: Face, spacing: f32) -> Option<[f32; 4]> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Kept = HashMap<(String, Face, [u32; 3]), Option<[f32; 4]>>;
    static KEPT: OnceLock<Mutex<Kept>> = OnceLock::new();
    let kept = KEPT.get_or_init(Mutex::default);
    let key = (line.to_string(), face, [px.to_bits(), spacing.to_bits(), crate::fonts::font_generation()]);
    if let Some(b) = kept.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *b;
    }
    let b = crate::boxes_extent(&outline_boxes(line, px, face, spacing).concat());
    let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= 4096 {
        kept.clear();
    }
    kept.insert(key, b);
    b
}

/// Where a label's name is underlined (#4825), in points from the label's centre: the left and
/// right of its last line's letters (a line with none, as after a break at the end, left out), and how far down the line is drawn, as far under names that
/// reach below the baseline as under those that don't, and clear of a halo. None for a label
/// turned, curved or with a background, whose line is always the simple one.
pub(crate) fn underline(l: &PlacedLabel) -> Option<[f32; 3]> {
    if l.angle.is_some_and(|a| a.abs() > 1e-3) || !l.glyphs.is_empty() || background_box(l).is_some() {
        return None;
    }
    let (px, face) = (l.size * 1.33, label_face(l));
    let ink = |text: &str, spacing: f32| ink_extent(text, px, face, spacing);
    let of = |(line, left, _, y)| Some((ink(line, l.spacing * 1.33)?, left, y));
    let (b, left, y) = placed_lines(l, 1.0).into_iter().rev().find_map(of)?;
    let low = ink("g", 0.0).map_or(b[3], |g| g[3].max(b[3]));
    let off = (crate::label_line::LETTER_GAP / 2.0).max(drawn_halo_reach(l)) + CALLOUT_WIDTH / 2.0;
    let (left, y) = (left - l.center_x(), y - l.y);
    Some([left + b[0], left + b[2] + thickening(l, px), y + low + off])
}

/// Draws `text` from `left` (pixels), its line centred on `cy`, at `px` in `face` with `spacing`
/// pixels between letters: italic in the family's italic face where it has one, else slanted.
/// Plain (sans, no spacing, upright) it draws as [`text_at`] does from the left.
pub fn styled_at(pm: &mut Canvas, text: &str, left: f32, cy: f32, px: f32, color: Rgba, face: Face, spacing: f32) {
    if !(left.is_finite() && cy.is_finite() && px.is_finite() && spacing.is_finite()) || px <= 0.0 {
        return;
    }
    let Some((f, slanted)) = face_font(face) else { return };
    let sf = f.as_scaled(em(f, px));
    let base = cy + (sf.ascent() + sf.descent()) / 2.0;
    let (glyphs, _, missing) = shape(text, px, f, sans_beside(f, face));
    crate::approximations::missing_glyphs(missing);
    if pm.is_recording() {
        keep_glyphs(pm, &glyphs, (left, base), px, spacing, color, |gf| leans(face, f, slanted, gf));
        return;
    }
    for (i, (gf, id, x, _)) in glyphs.into_iter().enumerate() {
        let italic = leans(face, f, slanted, gf);
        let g = id.with_scale_and_position(em(gf, px), ab_glyph::point(left + x + spacing * i as f32, base));
        let Some(og) = gf.outline_glyph(g) else { continue };
        let bb = og.px_bounds();
        if italic {
            slanted_glyph(pm, &og, base, color);
            continue;
        }
        og.draw(|gx, gy, cov| {
            // (Floored, so a row just above or left of the pixmap is clipped, not drawn on row 0.)
            blend_on(pm, (bb.min.x + gx as f32).floor() as i32, (bb.min.y + gy as f32).floor() as i32, color, cov);
        });
    }
}

/// The most pixels of one slanted glyph's coverage gathered before it is drawn.
const MAX_SLANTED_PIXELS: usize = 1 << 22;

/// Draws `og` slanted: each row leans right by its height above the baseline `base`, its coverage
/// split across the two pixels it falls between so the slant stays smooth. The halves are added up
/// before a pixel is drawn once: blended one after the other, two halves cover only three quarters
/// of it, and rows that fall between pixels came out lighter, in stripes across large letters.
fn slanted_glyph(pm: &mut Canvas, og: &ab_glyph::OutlinedGlyph, base: f32, color: Rgba) {
    let bb = og.px_bounds();
    let shift = |px_x: f32, px_y: f32| px_x + SLANT * (base - px_y - 0.5);
    // Columns from the leftmost a row can lean to, one more on the right for the split.
    let left = shift(bb.min.x, bb.max.y).min(shift(bb.min.x, bb.min.y)).floor();
    let right = shift(bb.max.x, bb.min.y).max(shift(bb.max.x, bb.max.y)).ceil() + 1.0;
    let (w, h) = ((right - left).max(0.0) as usize + 1, bb.height().max(0.0).ceil() as usize + 1);
    let Some(n) = w.checked_mul(h).filter(|n| *n <= MAX_SLANTED_PIXELS) else { return };
    #[cfg(test)]
    let acc = if SLANTED_GLYPH_FAILS.get() { None } else { reserved::<f32>(n) };
    #[cfg(not(test))]
    let acc = reserved::<f32>(n);
    let Some(mut acc) = acc else {
        pm.mark_allocation_failed();
        return;
    };
    acc.resize(n, 0.0);
    og.draw(|gx, gy, cov| {
        let s = shift(bb.min.x + gx as f32, bb.min.y + gy as f32);
        let (ix, frac) = (s.floor(), s - s.floor());
        let col = (ix - left) as usize;
        let at = gy as usize * w + col;
        if let Some(a) = acc.get_mut(at) {
            *a += cov * (1.0 - frac);
        }
        if col + 1 < w
            && let Some(a) = acc.get_mut(at + 1)
        {
            *a += cov * frac;
        }
    });
    for (i, cov) in acc.into_iter().enumerate() {
        if cov > 0.0 {
            let (col, row) = ((i % w) as f32, (i / w) as f32);
            blend_on(pm, (left + col) as i32, (bb.min.y + row).floor() as i32, color, cov);
        }
    }
}

/// Draws a placed label (logical coordinates) with its halo. A label turned with the map (one
/// along a street) is drawn upright into a picture of its own, which is turned into place.
pub fn draw(pm: &mut Canvas, l: &PlacedLabel, ppp: f32) {
    draw_callout(pm, l, ppp);
    draw_label_text(pm, l, ppp);
}

/// Draws a placed label as [`draw`] does, but for its callout's line.
pub(crate) fn draw_label_text(pm: &mut Canvas, l: &PlacedLabel, ppp: f32) {
    // Curved along a line: each character turned into its place, every character's halo
    // first, so none covers the letter before it.
    if !l.glyphs.is_empty() {
        let inks: &[Ink] = if l.halo.is_some() { &[Ink::Halo, Ink::Text] } else { &[Ink::Text] };
        // (The label without its characters, copied for each: not the characters each time.)
        let base = PlacedLabel { text: String::new(), align: 0.0, angle: None, glyphs: Vec::new(), ..l.clone() };
        for &ink in inks {
            for g in &l.glyphs {
                let one = PlacedLabel { text: g.text.clone(), x: l.x + g.dx, y: l.y + g.dy, ..base.clone() };
                draw_turned(pm, &one, g.angle, ppp, ink);
            }
        }
        return;
    }
    match l.angle {
        Some(a) if a.is_finite() && a.abs() > 1e-3 => draw_turned(pm, l, a, ppp, Ink::Both),
        _ => draw_upright(pm, l, ppp, Ink::Both),
    }
}

/// A label's callout line, from its feature to its text, under the text, with the dot it starts at
/// on a polygon's and its name's underline (and its halo under them, so they show over the map).
pub(crate) fn draw_callout(pm: &mut Canvas, l: &PlacedLabel, ppp: f32) {
    let Some([x0, y0, x1, y1]) = l.collide.callout else { return };
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to((l.x + x0) * ppp, (l.y + y0) * ppp);
    pb.line_to((l.x + x1) * ppp, (l.y + y1) * ppp);
    if let Some([x0, y0, x1, y1]) = l.collide.underline {
        pb.move_to((l.x + x0) * ppp, (l.y + y0) * ppp);
        pb.line_to((l.x + x1) * ppp, (l.y + y1) * ppp);
    }
    let Some(path) = pb.finish() else { return };
    let width = (CALLOUT_WIDTH * ppp).max(0.5);
    let inks = l.halo.map(|h| (h, width + 2.0 * ppp)).into_iter().chain([(l.color, width)]);
    for (c, w) in inks {
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.r(), c.g(), c.b(), c.a());
        paint.anti_alias = true;
        let stroke = tiny_skia::Stroke { width: w, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        if l.collide.callout_dot
            && let Some(dot) = tiny_skia::PathBuilder::from_circle(
                (l.x + x0) * ppp,
                (l.y + y0) * ppp,
                crate::label_line::CALLOUT_DOT * ppp + (w - width) / 2.0,
            )
        {
            pm.fill_path(&dot, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }
    }
}

/// How wide a callout's line is (points).
pub const CALLOUT_WIDTH: f32 = 0.9;

/// What of a label to draw: its halo, its text, or both (the halo under the text).
#[derive(Clone, Copy, PartialEq)]
enum Ink {
    Halo,
    Text,
    Both,
}

/// Draws `l` turned by `angle` (radians, clockwise) about its centre.
fn draw_turned(pm: &mut Canvas, l: &PlacedLabel, angle: f32, ppp: f32, ink: Ink) {
    let (w, h) = (label_width(l), block_height(&l.text, l.size).max(line_pitch(l.size)));
    // Room for the halo, and for the glyphs reaching past the line.
    // (The halo is drawn at most MAX_HALO_PX wide, so no more room is kept for it.)
    let pad = 4.0
        + l.size * 0.5
        + drawn_halo_reach(l).min(MAX_HALO_PX / ppp.max(f32::EPSILON))
        + background_reach(l).into_iter().fold(0.0, f32::max);
    let (pw, ph) = (((w + 2.0 * pad) * ppp).ceil(), ((h + 2.0 * pad) * ppp).ceil());
    if !(pw.is_finite() && ph.is_finite()) || pw > 4096.0 || ph > 4096.0 {
        return;
    }
    let (cx, cy) = (pw / ppp / 2.0, ph / ppp / 2.0);
    let upright = PlacedLabel { x: cx + l.align * w, y: cy, angle: None, framed: false, icon: None, ..l.clone() };
    let (tx, ty) = (l.center_x() * ppp, l.y * ppp);
    let t = Transform::from_translate(-pw / 2.0, -ph / 2.0).post_rotate(angle.to_degrees()).post_translate(tx, ty);
    if pm.is_recording() {
        // Kept turned: the upright label's glyphs and halo with the turn as their transform.
        pm.with_transform(t, |c| draw_upright(c, &upright, ppp, ink));
        return;
    }
    let Some(mut pic) = Canvas::try_new(pw.max(1.0) as u32, ph.max(1.0) as u32) else {
        pm.mark_allocation_failed();
        return;
    };
    draw_upright(&mut pic, &upright, ppp, ink);
    if pic.allocation_failed() {
        pm.mark_allocation_failed();
        return;
    }
    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..tiny_skia::PixmapPaint::default() };
    pm.draw_pixmap(0, 0, pic.pixmap().as_ref(), &paint, t, None);
}

/// Each line of an upright label at `ppp` pixels a point: its text, its left edge (where the pen
/// starts), its width, its centre y.
///
/// Several lines (#577) as the map view draws them: each aligned in a block as wide as the widest
/// (from its left unless a text graphic says otherwise, #535), the block centred on the label's
/// point. Each line is measured once: its width places it, the widest sizes the block.
fn placed_lines(l: &PlacedLabel, ppp: f32) -> Vec<(&str, f32, f32, f32)> {
    let (cx, cy) = (l.center_x() * ppp, l.y * ppp);
    let widths: Vec<(&str, f32)> = lines(&l.text).map(|line| (line, line_width(l, line, ppp))).collect();
    let (n, line_h) = (widths.len(), line_pitch(l.size) * ppp);
    let w = widths.iter().map(|(_, lw)| *lw).fold(0.0, f32::max);
    let top = cy - n.saturating_sub(1) as f32 * line_h / 2.0;
    widths
        .into_iter()
        .enumerate()
        .map(|(i, (line, lw))| {
            let free = match l.line_align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (w - lw) / 2.0,
                TextAlign::Right => w - lw,
            };
            (line, cx - w / 2.0 + free, lw, top + i as f32 * line_h)
        })
        .collect()
}

/// Draws an upright label: its frame when selected, then its halo and text as `ink` says.
fn draw_upright(pm: &mut Canvas, l: &PlacedLabel, ppp: f32, ink: Ink) {
    let px = l.size * 1.33 * ppp;
    let placed = placed_lines(l, ppp);
    let (n, line_h) = (placed.len(), line_pitch(l.size) * ppp);
    if l.framed {
        let [x0, y0, x1, y1] = frame_box(l).map(|v| v * ppp);
        if let Some(r) = Rect::from_ltrb(x0, y0, x1, y1) {
            frame(pm, r, ppp);
        }
    }
    let top = l.y * ppp - n.saturating_sub(1) as f32 * line_h / 2.0;
    let (styled, spacing) = (styled(l), l.spacing * 1.33 * ppp);
    // Bold with no heavier face to draw it in: each line drawn again a little to its right.
    let thick = thickening(l, px);
    let put = |pm: &mut Canvas, &(line, left, lw, y): &(&str, f32, f32, f32), color: Rgba, (dx, dy): (f32, f32)| {
        for (strike, dx) in std::iter::once(dx).chain((thick > 0.0).then_some(dx + thick)).enumerate() {
            let draw = |pm: &mut Canvas| {
                if styled {
                    styled_at(pm, line, left + dx, y + dy, px, color, label_face(l), spacing);
                } else {
                    draw_text(pm, line, left + lw / 2.0, y, px, color, l.bold, (dx, dy));
                }
            };
            if strike == 0 {
                draw(pm);
            } else {
                pm.decoration(draw);
            }
        }
    };
    if pm.is_recording() {
        // Kept as vectors: the background, then each line's halo as a copy of its glyphs filled
        // and stroked all round (text a PDF keeps as text, #1815), then the text as glyphs.
        if ink != Ink::Text {
            draw_background(pm, l, ppp);
        }
        if let Some(h) = l.halo.filter(|_| ink != Ink::Text) {
            let r = match l.halo_width {
                Some(width) => (halo_reach(width) * 1.33 * ppp).min(MAX_HALO_PX),
                None => 1.2 * ppp,
            };
            // (No width, no halo, as the pixels have it; none built once the recording has
            // overflowed, as nothing more is kept.)
            for line in placed.iter().filter(|_| r > 0.0) {
                if pm.overflowed() {
                    break;
                }
                keep_halo(pm, r, h, |c, color| put(c, line, color, (0.0, 0.0)));
            }
        }
        if ink != Ink::Halo {
            for line in &placed {
                put(pm, line, l.color, (0.0, 0.0));
            }
        }
        return;
    }
    // Its background under everything.
    if ink != Ink::Text {
        draw_background(pm, l, ppp);
    }
    // Every line's halo first, so none covers the line above it.
    if let Some(h) = l.halo.filter(|_| ink != Ink::Text) {
        match l.halo_width {
            // As wide as its class sets it: the letters spread that far all round, as QGIS's
            // buffer, in one coat (a see-through halo isn't darker where letters are close; on a
            // curved label, each letter's is its own).
            Some(width) => {
                // At most MAX_HALO_PX: a halo grown far past any map's needs (a reference scale
                // at a high resolution) can't take the memory and time of a huge one.
                let r = (halo_reach(width) * 1.33 * ppp).min(MAX_HALO_PX);
                // Its reach, and room for a slant's overhang (the lines' rows already hold the
                // letters' height).
                let bounds = [
                    placed.iter().map(|p| p.1).fold(f32::MAX, f32::min),
                    top - line_h,
                    placed.iter().map(|p| p.1 + p.2).fold(f32::MIN, f32::max),
                    top + n as f32 * line_h,
                ];
                spread_halo(pm, bounds, px, r, h, |mask, offset| {
                    for line in &placed {
                        put(mask, line, Rgba::rgb(0, 0, 0), offset);
                    }
                });
            }
            None => {
                let r = 1.2 * ppp;
                let ring = [
                    (-r, 0.0),
                    (r, 0.0),
                    (0.0, -r),
                    (0.0, r),
                    (-r * 0.7, -r * 0.7),
                    (r * 0.7, r * 0.7),
                    (-r * 0.7, r * 0.7),
                    (r * 0.7, -r * 0.7),
                ];
                for line in &placed {
                    for offset in ring {
                        put(pm, line, h, offset);
                    }
                }
            }
        }
    }
    if ink == Ink::Halo {
        return;
    }
    for line in &placed {
        put(pm, line, l.color, (0.0, 0.0));
    }
}

/// The widest halo a label class sets (points); a reference scale grows it up to
/// [`rustgis_map::SIZE_FACTORS`] times.
const MAX_HALO: f32 = *rustgis_map::symbology::HALO_WIDTH.end() as f32;

/// How far past its letters a label's halo of its own width reaches (the label's units: points ×
/// 1.33, as its text's size), none when no halo is drawn (turned off, or fully see-through). Labels
/// are placed once for every pixel density they are drawn at, so this is the reach the class asks
/// for; only drawing holds a halo to [`MAX_HALO_PX`] pixels.
pub fn drawn_halo_reach(l: &PlacedLabel) -> f32 {
    l.halo.filter(|h| h.a() > 0).and(l.halo_width).map_or(0.0, |w| halo_reach(w) * 1.33)
}

/// How far a label's halo of `width` reaches (points): at most [`MAX_HALO`] grown by the most a
/// reference scale grows a label ([`rustgis_map::SIZE_FACTORS`]), so one grown with its label isn't
/// cut back (its class's own width is already within [`MAX_HALO`]); none for a width of no number.
pub fn halo_reach(width: f32) -> f32 {
    let most = MAX_HALO * rustgis_map::SIZE_FACTORS.1 as f32;
    if width.is_finite() { width.clamp(0.0, most) } else { 0.0 }
}

/// The widest halo drawn on a picture (pixels; about 64 points at 300 dpi): with the mask held to
/// the picture and this reach round it, a halo's memory and time stay near the picture's own.
const MAX_HALO_PX: f32 = 256.0;

/// How far a halo `width` points wide is drawn past its letters on a picture of `ppp` pixels a
/// point, at most [`MAX_HALO_PX`].
pub(crate) fn halo_reach_px(width: f32, ppp: f32) -> f32 {
    (halo_reach(width) * 1.33 * ppp).min(MAX_HALO_PX)
}

/// Whether pixel `(x, y)` of `cover` (`w` × `h`) is a seed [`spread`] measures halo distance from:
/// every pixel the letters mostly cover (`>= 0.5`), and, on strokes thinner than a pixel, the
/// 1-pixel spine along the stroke's horizontal or vertical ridge when `1/16 <= cover < 0.5`, no
/// pixel within Chebyshev distance 2 has `cover >= 0.5`, and steepest 8-connected ascent reaches a
/// `< 0.5` peak within 16 steps (longer strictly climbing ramps and fringes reaching `>= 0.5` do
/// not seed).
fn halo_seed(cover: &[f32], w: usize, h: usize, x: usize, y: usize) -> bool {
    let at = |cx: Option<usize>, cy: Option<usize>| match (cx, cy) {
        (Some(cx), Some(cy)) if cx < w && cy < h => cover.get(cy * w + cx).copied().unwrap_or(0.0),
        _ => 0.0,
    };
    let c = at(Some(x), Some(y));
    if c >= 0.5 {
        return true;
    }
    if !(1.0 / 16.0..0.5).contains(&c) {
        return false;
    }
    for ny in y.saturating_sub(2)..=y.saturating_add(2).min(h.saturating_sub(1)) {
        for nx in x.saturating_sub(2)..=x.saturating_add(2).min(w.saturating_sub(1)) {
            if at(Some(nx), Some(ny)) >= 0.5 {
                return false;
            }
        }
    }
    let (left, right) = (at(x.checked_sub(1), Some(y)), at(x.checked_add(1), Some(y)));
    let (up, down) = (at(Some(x), y.checked_sub(1)), at(Some(x), y.checked_add(1)));
    // Across a thin stroke's width the pixel is a local peak; `>=` on one side and `>` on the
    // other breaks an exact 50/50 two-pixel split to one column or row instead of a 2-px ribbon.
    let (along_x, along_y) = (left + right, up + down);
    let on_vertical_spine = c >= left && c > right && c >= 0.5 * up.max(down);
    let on_horizontal_spine = c >= up && c > down && c >= 0.5 * left.max(right);
    let on_spine = if along_y > along_x {
        on_vertical_spine
    } else if along_x > along_y {
        on_horizontal_spine
    } else {
        on_vertical_spine && on_horizontal_spine
    };
    if !on_spine {
        return false;
    }
    // Any wider monotone outer fringe climbs into a `>= 0.5` stroke or keeps climbing past 16
    // steps, adding no seed; a thin stroke tops out at its `< 0.5` ridge within a few pixels.
    let (mut cx, mut cy, mut cur) = (x, y, c);
    for _ in 0..16 {
        let mut next = (cx, cy, cur);
        for ny in [cy.checked_sub(1), Some(cy), cy.checked_add(1)].into_iter().flatten() {
            for nx in [cx.checked_sub(1), Some(cx), cx.checked_add(1)].into_iter().flatten() {
                let v = at(Some(nx), Some(ny));
                if v > next.2 {
                    next = (nx, ny, v);
                }
            }
        }
        if next.2 >= 0.5 {
            return false;
        }
        if next.2 <= cur {
            return true;
        }
        (cx, cy, cur) = next;
    }
    false
}

/// How much of each of `mask`'s pixels a halo `r` pixels wide covers: its letters' coverage spread
/// `r` pixels all round, the edge smooth (a disc, as a round-joined stroke reaches). The distance
/// from each pixel to the nearest seed pixel ([`halo_seed`]) is exact (a squared Euclidean
/// distance transform, Felzenszwalb and Huttenlocher), so the work grows with the mask's area,
/// not with the halo's width.
/// Its buffers, about 16 bytes a pixel of the mask, are reserved without aborting: `None` when one
/// can't be allocated.
fn spread(mask: &Pixmap, r: f32) -> Option<Vec<f32>> {
    const FAR: f64 = 1e20;
    #[cfg(test)]
    if SPREAD_FAILS.get() {
        return None;
    }
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    let n = w.checked_mul(h)?;
    let mut cover: Vec<f32> = reserved(n)?;
    cover.extend(mask.pixels().iter().map(|p| f32::from(p.alpha()) / 255.0));
    let mut d: Vec<f64> = reserved(n)?;
    d.extend((0..n).map(|i| if halo_seed(&cover, w, h, i % w, i / w) { 0.0 } else { FAR }));
    // Room for the longest line, columns and rows alike, so no run grows a buffer.
    let mut edt = Edt::with_room(w.max(h))?;
    // Down each column, then along each row.
    let mut col: Vec<f64> = reserved(h)?;
    col.resize(h, FAR);
    for x in 0..w {
        for (y, c) in col.iter_mut().enumerate() {
            *c = d.get(y * w + x).copied().unwrap_or(FAR);
        }
        for (y, v) in edt.run(&col).iter().enumerate() {
            if let Some(slot) = d.get_mut(y * w + x) {
                *slot = *v;
            }
        }
    }
    for y in 0..h {
        if let Some(row) = d.get_mut(y * w..(y + 1) * w) {
            let done = edt.run(row);
            row.copy_from_slice(done);
        }
    }
    let mut out: Vec<f32> = reserved(n)?;
    out.extend(cover.iter().zip(&d).map(|(&c, &d2)| c.max((r + 0.5 - d2.sqrt() as f32).clamp(0.0, 1.0))));
    Some(out)
}

#[cfg(test)]
thread_local! {
    /// Test hook: [`spread`] fails, as when its buffers can't be allocated.
    static SPREAD_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test hook: [`slanted_glyph`] fails to reserve its coverage buffer.
    static SLANTED_GLYPH_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// An empty vector with room for `n` items, reserved without aborting.
fn reserved<T>(n: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    Some(v)
}

/// The one-dimensional squared distance transform (the lower envelope of parabolas), its buffers
/// kept between rows.
#[derive(Default)]
struct Edt {
    v: Vec<usize>,
    z: Vec<f64>,
    out: Vec<f64>,
}

impl Edt {
    /// One whose buffers have room for lines up to `n` long, reserved without aborting.
    fn with_room(n: usize) -> Option<Edt> {
        Some(Edt { v: reserved(n.max(1))?, z: reserved(n.checked_add(1)?)?, out: reserved(n)? })
    }

    /// For each `q`, the least `(q - p)² + f[p]` over `p`.
    fn run(&mut self, f: &[f64]) -> &[f64] {
        let n = f.len();
        self.v.clear();
        self.v.resize(n.max(1), 0);
        self.z.clear();
        self.z.resize(n + 1, f64::INFINITY);
        self.out.clear();
        self.out.resize(n, 0.0);
        if n == 0 {
            return &self.out;
        }
        let (v, z) = (&mut self.v, &mut self.z);
        // Squared in f64: `p * p` in usize overflows past 65,536 on 32-bit targets (the browser).
        let at = |p: usize| f.get(p).copied().unwrap_or(f64::INFINITY) + (p as f64) * (p as f64);
        let mut k = 0;
        z[0] = f64::NEG_INFINITY;
        for q in 1..n {
            let mut s = (at(q) - at(v[k])) / (2.0 * (q - v[k]) as f64);
            // z[0] is -inf, so this stops at k = 0.
            while s <= z[k] {
                k -= 1;
                s = (at(q) - at(v[k])) / (2.0 * (q - v[k]) as f64);
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f64::INFINITY;
        }
        k = 0;
        // (`out` holds `n` values, one for each q.)
        for (q, out) in self.out.iter_mut().enumerate() {
            while z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            let dq = q as f64 - p as f64;
            *out = dq * dq + f.get(p).copied().unwrap_or(f64::INFINITY);
        }
        &self.out
    }
}

/// [`spread`] read directly, for tests: each pixel's distance to every seed pixel ([`halo_seed`]).
#[cfg(test)]
fn spread_direct(mask: &Pixmap, r: f32) -> Vec<f32> {
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    let cover: Vec<f32> = mask.pixels().iter().map(|p| f32::from(p.alpha()) / 255.0).collect();
    let seeds: Vec<(usize, usize)> =
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| halo_seed(&cover, w, h, x, y)).collect();
    (0..w * h)
        .map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let d = seeds.iter().map(|&(sx, sy)| (x - sx as f32).hypot(y - sy as f32)).fold(f32::INFINITY, f32::min);
            cover[i].max((r + 0.5 - d).clamp(0.0, 1.0))
        })
        .collect()
}

/// The selection's frame: a light fill and an outline in the selection colour.
fn frame(pm: &mut Canvas, r: Rect, ppp: f32) {
    let path = tiny_skia::PathBuilder::from_rect(r);
    let fill = crate::paint(crate::SELECTION.with_alpha(40), 1.0);
    pm.fill_path(&path, &fill, tiny_skia::FillRule::Winding, Transform::identity(), None);
    let stroke = tiny_skia::Stroke { width: 2.0 * ppp, ..tiny_skia::Stroke::default() };
    pm.stroke_path(&path, &crate::paint(crate::SELECTION, 1.0), &stroke, Transform::identity(), None);
}

/// A two-tone scale bar in the lower-left corner.
/// `ground_per_pt` is ground metres per logical pixel at the centre of view.
pub fn scale_bar(pm: &mut Canvas, view: &View, ground_per_pt: f64) {
    let ppp = view.pixels_per_point as f32;
    let target = rustgis_geom::nice_distance(ground_per_pt * 120.0);
    if target <= 0.0 {
        return;
    }
    let len = (target / ground_per_pt) as f32;
    let (x0, y0) = (16.0 * ppp, pm.height() as f32 - 22.0 * ppp);
    let mut bg = Paint::default();
    bg.set_color_rgba8(255, 255, 255, 210);
    if let Some(r) = Rect::from_xywh(x0 - 6.0 * ppp, y0 - 18.0 * ppp, len * ppp + 12.0 * ppp, 30.0 * ppp) {
        pm.fill_rect(r, &bg, Transform::identity(), None);
    }
    for i in 0..4 {
        let mut p = Paint::default();
        if i % 2 == 0 {
            p.set_color_rgba8(40, 40, 40, 255);
        } else {
            p.set_color_rgba8(250, 250, 250, 255);
        }
        if let Some(r) = Rect::from_xywh(x0 + len * ppp * i as f32 / 4.0, y0, len * ppp / 4.0, 5.0 * ppp) {
            pm.fill_rect(r, &p, Transform::identity(), None);
        }
    }
    let label = PlacedLabel {
        text: rustgis_geom::format_distance(target),
        x: (x0 / ppp) + len / 2.0,
        y: y0 / ppp - 8.0,
        size: 8.0,
        color: Rgba::rgb(30, 30, 30),
        halo: None,
        halo_width: None,
        bold: false,
        icon: None,
        align: 0.0,
        framed: false,
        italic: false,
        spacing: 0.0,
        font: None,
        line_align: TextAlign::Left,
        angle: None,
        collide: Default::default(),
        glyphs: Vec::new(),
        background: None,
    };
    draw(pm, &label, ppp);
}

/// Horizontal alignment for [`text_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Draws one line of text at pixel position (`x`, `y`) (`y` is the line's middle), `px_size`
/// pixels tall, optionally with a white halo.
pub fn text_at(pm: &mut Canvas, text: &str, x: f32, y: f32, px_size: f32, color: Rgba, bold: bool, align: Align, halo: bool) {
    if !(x.is_finite() && y.is_finite() && px_size.is_finite()) || px_size <= 0.0 {
        return;
    }
    let cx = match align {
        Align::Center => x,
        Align::Left => x + measure(text, px_size / 1.33, bold) / 2.0,
        Align::Right => x - measure(text, px_size / 1.33, bold) / 2.0,
    };
    if halo && pm.is_recording() {
        let r = (px_size * 0.09).max(1.0);
        keep_halo(pm, r, Rgba::new(255, 255, 255, 230), |c, color| draw_text(c, text, cx, y, px_size, color, bold, (0.0, 0.0)));
    } else if halo {
        let r = (px_size * 0.09).max(1.0);
        for (dx, dy) in [(-r, 0.0), (r, 0.0), (0.0, -r), (0.0, r)] {
            draw_text(pm, text, cx, y, px_size, Rgba::new(255, 255, 255, 230), bold, (dx, dy));
        }
    }
    draw_text(pm, text, cx, y, px_size, color, bold, (0.0, 0.0));
}

/// Draws one line of text centred at pixel position (`x`, `y`), `px_size` pixels tall, turned by
/// `angle` (radians, clockwise) about that place; [`text_at`] when it isn't turned.
pub fn text_turned_at(pm: &mut Canvas, text: &str, x: f32, y: f32, px_size: f32, color: Rgba, angle: f32) {
    if angle == 0.0 || !angle.is_finite() {
        text_at(pm, text, x, y, px_size, color, false, Align::Center, false);
        return;
    }
    if pm.is_recording() {
        // Kept turned: the upright text's glyphs with the turn as their transform.
        pm.with_transform(Transform::from_rotate_at(angle.to_degrees(), x, y), |c| {
            text_at(c, text, x, y, px_size, color, false, Align::Center, false);
        });
        return;
    }
    // The glyphs' outlines as one path, filled turned: no picture of its own, whatever its size.
    let Some(f0) = font(false) else { return };
    let sf0 = f0.as_scaled(em(f0, px_size));
    let (glyphs, width, missing) = shape(text, px_size, f0, None);
    crate::approximations::missing_glyphs(missing);
    let (x0, base) = (x - width / 2.0, y + (sf0.ascent() + sf0.descent()) / 2.0);
    let mut pb = tiny_skia::PathBuilder::new();
    for (f, id, gx, _) in glyphs {
        let sf = f.as_scaled(em(f, px_size));
        let (hs, vs) = (sf.h_scale_factor(), sf.v_scale_factor());
        let Some(o) = f.outline(id) else { continue };
        let at = |p: ab_glyph::Point| (x0 + gx + p.x * hs, base - p.y * vs);
        let mut last: Option<ab_glyph::Point> = None;
        for c in o.curves.iter().take(MAX_TURNED_CURVES) {
            use ab_glyph::OutlineCurve;
            let (start, end) = match c {
                OutlineCurve::Line(a, b) | OutlineCurve::Quad(a, _, b) | OutlineCurve::Cubic(a, _, _, b) => (*a, *b),
            };
            if last != Some(start) {
                if last.is_some() {
                    pb.close();
                }
                let (sx, sy) = at(start);
                pb.move_to(sx, sy);
            }
            match c {
                OutlineCurve::Line(_, b) => {
                    let (bx, by) = at(*b);
                    pb.line_to(bx, by);
                }
                OutlineCurve::Quad(_, k, b) => {
                    let ((kx, ky), (bx, by)) = (at(*k), at(*b));
                    pb.quad_to(kx, ky, bx, by);
                }
                OutlineCurve::Cubic(_, k1, k2, b) => {
                    let ((ax, ay), (cx, cy), (bx, by)) = (at(*k1), at(*k2), at(*b));
                    pb.cubic_to(ax, ay, cx, cy, bx, by);
                }
            }
            last = Some(end);
        }
        if last.is_some() {
            pb.close();
        }
    }
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r(), color.g(), color.b(), color.a());
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, Transform::from_rotate_at(angle.to_degrees(), x, y), None);
}

/// The most curves of one glyph [`text_turned_at`] draws: a damaged font's glyph can't hold it up.
const MAX_TURNED_CURVES: usize = 4096;

/// A glyph [`shape`] lays out: its face, glyph, pen position and character.
type Shaped = (&'static FontRef<'static>, GlyphId, f32, char);

/// Keeps `glyphs` on a recording canvas as runs of glyphs, from `origin` (the pen's start on the
/// baseline) with `spacing` more between letters: a run for each stretch in one face and lean,
/// `lean` saying which faces' glyphs lean (a slant where the family has no italic).
fn keep_glyphs(
    pm: &mut Canvas,
    glyphs: &[Shaped],
    origin: (f32, f32),
    px: f32,
    spacing: f32,
    color: Rgba,
    lean: impl Fn(&FontRef<'static>) -> bool,
) {
    for run in glyph_runs(glyphs, origin, px, spacing, color, lean) {
        pm.glyphs(run);
    }
}

/// `glyphs` as runs of one face each, from `origin` (the pen's start on the baseline), `spacing`
/// pixels between letters, those in a face `lean` says slanted.
fn glyph_runs(
    glyphs: &[Shaped],
    origin: (f32, f32),
    px: f32,
    spacing: f32,
    color: Rgba,
    lean: impl Fn(&FontRef<'static>) -> bool,
) -> Vec<crate::vector::GlyphRun> {
    let placed: Vec<(usize, &Shaped)> = glyphs.iter().enumerate().collect();
    let mut runs = Vec::new();
    for run in placed.chunk_by(|a, b| std::ptr::eq(a.1.0, b.1.0)) {
        let Some(&(_, &(font, ..))) = run.first() else { continue };
        let kx = if lean(font) { -SLANT } else { 0.0 };
        runs.push(crate::vector::GlyphRun {
            font,
            size: px,
            color: tiny_skia::Color::from_rgba8(color.r(), color.g(), color.b(), color.a()),
            transform: Transform::from_row(1.0, 0.0, kx, 1.0, origin.0, origin.1),
            glyphs: run.iter().map(|&(i, &(_, id, x, ch))| crate::vector::Glyph { id, x: x + spacing * i as f32, ch }).collect(),
            halo: None,
            decorative: false,
            outline: None,
            hatch: None,
        });
    }
    runs
}

/// How a text's letters are filled (#3459): in its colour, not at all, or with lines in its
/// colour (their angle, spacing and width in pixels; the slant the glyphs' own).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LetterFill {
    Solid,
    None,
    Hatch(crate::vector::GlyphHatch),
}

/// Draws `text` as [`styled_at`] does, its letters filled in `color` as `fill` says (#3459): in
/// it, not at all, or hatched with lines in it inside them; with `outline` (its colour, and its
/// width in pixels) along their edges, centred on them and round-joined. On a recording it is kept
/// as the text's one run, the outline its stroke and the hatch its lines. An outline of no width,
/// or one that isn't a number, is none, as is a hatch that isn't drawn
/// ([`crate::vector::GlyphRun::drawn_hatch`]): the text is then drawn filled.
///
/// Without an outline the letters are filled even when `fill` is none, so they never vanish
/// unsaid. No layout reaches that: the commands refuse `"fill": "none"` without an outline, and
/// [`rustgis_map::layout::Layout::clamp`] fills such letters again as a file is read.
#[expect(clippy::too_many_arguments, reason = "the text's place, size, face and spacing, and its paint")]
pub fn styled_outlined_at(
    pm: &mut Canvas,
    text: &str,
    left: f32,
    cy: f32,
    px: f32,
    (color, fill): (Rgba, LetterFill),
    face: Face,
    spacing: f32,
    outline: Option<(Rgba, f32)>,
) {
    let outline = outline.filter(|(_, w)| w.is_finite() && *w > 0.0);
    let hatch = match fill {
        LetterFill::Hatch(h) if [h.angle, h.spacing, h.width].iter().all(|v| v.is_finite()) && h.spacing > 0.0 && h.width > 0.0 => Some(h),
        _ => None,
    };
    if outline.is_none() && hatch.is_none() {
        styled_at(pm, text, left, cy, px, color, face, spacing);
        return;
    }
    // Filled unless hatched, or without a fill round an outline.
    let solid = hatch.is_none() && (fill != LetterFill::None || outline.is_none());
    if pm.is_recording() {
        let draw = |c: &mut Canvas| styled_at(c, text, left, cy, px, color, face, spacing);
        let hatched = |c: &mut Canvas| match hatch {
            Some(h) => c.hatched(h, draw),
            None => draw(c),
        };
        match outline {
            Some((ink, width)) => {
                let line = tiny_skia::Color::from_rgba8(ink.r(), ink.g(), ink.b(), ink.a());
                pm.outlined(crate::vector::GlyphOutline { color: line, width, fill: solid }, hatched);
            }
            None => hatched(pm),
        }
        return;
    }
    if solid {
        styled_at(pm, text, left, cy, px, color, face, spacing);
    }
    if !(left.is_finite() && cy.is_finite() && px.is_finite() && spacing.is_finite()) || px <= 0.0 {
        return;
    }
    let Some((f, slanted)) = face_font(face) else { return };
    let sf = f.as_scaled(em(f, px));
    let base = cy + (sf.ascent() + sf.descent()) / 2.0;
    let (glyphs, _, missing) = shape(text, px, f, sans_beside(f, face));
    if !solid {
        // Said once: `styled_at` says it for filled letters.
        crate::approximations::missing_glyphs(missing);
    }
    let paint_of = |c: Rgba| {
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.r(), c.g(), c.b(), c.a());
        paint.anti_alias = true;
        paint
    };
    for run in glyph_runs(&glyphs, (left, base), px, spacing, color, |gf| leans(face, f, slanted, gf)) {
        let Some(path) = run.outline() else { continue };
        // The lines level however the run leans, as a recording keeps them.
        let size = (pm.width(), pm.height());
        let lean = |h| crate::vector::GlyphHatch { slant: run.transform.kx, ..h };
        match hatch.map(|h| crate::vector::hatch_pixels(&path, lean(h), &paint_of(color), run.transform, size)) {
            Some(Some((x, y, pic))) => pm.draw_pixmap(x, y, pic.as_ref(), &tiny_skia::PixmapPaint::default(), Transform::identity(), None),
            // Lines that can't be drawn: the letters filled, never left blank.
            Some(None) => pm.fill_path(&path, &paint_of(color), tiny_skia::FillRule::Winding, run.transform, None),
            None => {}
        }
        if let Some((ink, width)) = outline {
            let stroke = tiny_skia::Stroke {
                width,
                line_join: tiny_skia::LineJoin::Round,
                line_cap: tiny_skia::LineCap::Round,
                ..tiny_skia::Stroke::default()
            };
            pm.stroke_path(&path, &paint_of(ink), &stroke, run.transform, None);
        }
    }
}

/// Paints `color` over the letters `draw` puts on a mask, spread `r` pixels all round, in one
/// coat: `draw` is given the offset to draw them at, and `bounds` (left, top, right, bottom) holds
/// them, `px` pixels tall.
fn spread_halo(pm: &mut Canvas, bounds: [f32; 4], px: f32, r: f32, color: Rgba, draw: impl FnOnce(&mut Canvas, (f32, f32))) {
    // Their reach, and room for a slant's overhang (the bounds already hold the letters' height).
    let pad = r + 0.4 * px + 2.0;
    let [x0, y0, x1, y1] = bounds;
    // Only what can show: the picture's part of it, and its halo's reach beyond.
    let (pw, ph) = (pm.width() as f32, pm.height() as f32);
    let (x0, y0) = ((x0 - pad).max(-pad).floor(), (y0 - pad).max(-pad).floor());
    let (x1, y1) = ((x1 + pad).min(pw + pad).ceil(), (y1 + pad).min(ph + pad).ceil());
    // (None at all for a halo no wider than nothing.)
    if !(r > 0.0 && x1 > x0 && y1 > y0) {
        return;
    }
    let Some(mut mask) = Canvas::try_new((x1 - x0) as u32, (y1 - y0) as u32) else {
        pm.mark_allocation_failed();
        return;
    };
    draw(&mut mask, (-x0, -y0));
    if mask.allocation_failed() {
        pm.mark_allocation_failed();
        return;
    }
    let Some(cover) = spread(mask.pixmap(), r) else {
        pm.mark_allocation_failed();
        return;
    };
    let w = mask.width() as usize;
    for (i, c) in cover.into_iter().enumerate() {
        blend_on(pm, x0 as i32 + (i % w) as i32, y0 as i32 + (i / w) as i32, color, c);
    }
}

/// The halo [`styled_at`] is drawn over, for a layout element's text (#3633): `color` reaching
/// `width` points beyond the letters, `ppp` pixels a logical point (a point is 1.33); kept as
/// text on a recording, as a label's is.
#[expect(clippy::too_many_arguments, reason = "the text's place, size, face and spacing, and its halo")]
pub fn styled_halo_at(pm: &mut Canvas, text: &str, left: f32, cy: f32, px: f32, face: Face, spacing: f32, halo: (Rgba, f64), ppp: f32) {
    line_halo_at(pm, &[(text, left, cy, px, face)], spacing, halo, ppp);
}

/// [`styled_halo_at`] for the parts of a text, each its text, left edge, middle, size and face: one coat
/// together, so a see-through one doesn't double where they meet.
pub(crate) fn line_halo_at(pm: &mut Canvas, parts: &[(&str, f32, f32, f32, Face)], spacing: f32, (color, width): (Rgba, f64), ppp: f32) {
    let r = halo_reach_px(width as f32, ppp);
    let placed = parts.iter().all(|(_, left, cy, px, _)| left.is_finite() && cy.is_finite() && px.is_finite() && *px > 0.0);
    // The largest of their sizes.
    let Some(tall) = parts.iter().map(|p| p.3).reduce(f32::max) else { return };
    if !(placed && r > 0.0) {
        return;
    }
    if pm.is_recording() {
        if !pm.overflowed() {
            keep_halo(pm, r, color, |c, color| {
                for &(text, left, cy, px, face) in parts {
                    styled_at(c, text, left, cy, px, color, face, spacing);
                }
            });
        }
        return;
    }
    // Where their letters ink, which spacing and an italic's lean take past their advance.
    let mut bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for &(text, left, cy, px, face) in parts {
        let (lo, hi) = styled_extent(text, px, face, spacing);
        let [x0, y0, x1, y1] = bounds;
        let right = left + hi.max(measure_in(text, px / 1.33, face));
        bounds = [x0.min(left + lo.min(0.0)), y0.min(cy - px), x1.max(right), y1.max(cy + px)];
    }
    spread_halo(pm, bounds, tall, r, color, |mask, (dx, dy)| {
        for &(text, left, cy, px, face) in parts {
            styled_at(mask, text, left + dx, cy + dy, px, Rgba::rgb(0, 0, 0), face, spacing);
        }
    });
}

/// Keeps a halo `r` pixels wide in `color` round the text `draw` sets (given the colour to set it
/// in): a copy of its glyphs, filled and stroked twice `r` wide, rounded (#1815), opaque in a
/// group at the colour's alpha, so a see-through halo is one coat where glyphs overlap.
fn keep_halo(pm: &mut Canvas, r: f32, color: Rgba, draw: impl FnOnce(&mut Canvas, Rgba)) {
    pm.group(f32::from(color.a()) / 255.0, |c| c.halo(2.0 * r, |c| draw(c, color.with_alpha(255))));
}

#[cfg(test)]
mod spread_tests {
    use super::*;

    #[test]
    fn turned_label_allocation_failure_marks_its_canvas_incomplete() {
        let mut label = crate::tests::label("Turned", 50.0, None, 0.0);
        (label.y, label.size) = (50.0, 14.0);
        let ppp = 1.0;
        let (w, h) = (label_width(&label), block_height(&label.text, label.size).max(line_pitch(label.size)));
        let pad = 4.0
            + label.size * 0.5
            + drawn_halo_reach(&label).min(MAX_HALO_PX / ppp)
            + background_reach(&label).into_iter().fold(0.0, f32::max);
        let side = (((w + 2.0 * pad) * ppp).ceil() as u32, ((h + 2.0 * pad) * ppp).ceil() as u32);
        let mut canvas = Canvas::new(120, 100).unwrap();
        crate::canvas::FAIL_SIDE.set(Some(side));
        draw_turned(&mut canvas, &label, 0.4, ppp, Ink::Both);
        crate::canvas::FAIL_SIDE.set(None);
        assert!(canvas.allocation_failed());
    }

    #[test]
    fn halo_mask_allocation_failure_marks_its_canvas_incomplete() {
        let mut canvas = Canvas::new(100, 100).unwrap();
        crate::canvas::FAIL_SIDE.set(Some((26, 26)));
        spread_halo(&mut canvas, [10.0, 10.0, 20.0, 20.0], 10.0, 2.0, Rgba::rgb(0, 0, 0), |_, _| {});
        crate::canvas::FAIL_SIDE.set(None);
        assert!(canvas.allocation_failed());
    }

    /// The halo's spread buffers are reserved without aborting: when they can't be allocated after
    /// the mask was, the canvas is marked.
    #[test]
    fn halo_spread_allocation_failure_marks_its_canvas_incomplete() {
        let mut canvas = Canvas::new(100, 100).unwrap();
        SPREAD_FAILS.set(true);
        spread_halo(&mut canvas, [10.0, 10.0, 20.0, 20.0], 10.0, 2.0, Rgba::rgb(0, 0, 0), |_, _| {});
        SPREAD_FAILS.set(false);
        assert!(canvas.allocation_failed());
        let mut drawn = Canvas::new(100, 100).unwrap();
        spread_halo(&mut drawn, [10.0, 10.0, 20.0, 20.0], 10.0, 2.0, Rgba::rgb(0, 0, 0), |_, _| {});
        assert!(!drawn.allocation_failed());
    }

    /// A synthetic italic's coverage buffer is reserved without aborting: when it can't be
    /// allocated, the canvas is marked; otherwise the italic draws.
    #[test]
    fn slanted_glyph_allocation_failure_marks_its_canvas_incomplete() {
        let face = Face { italic: true, ..Face::default() };
        let mut canvas = Canvas::new(100, 100).unwrap();
        SLANTED_GLYPH_FAILS.set(true);
        styled_at(&mut canvas, "Italic", 4.0, 50.0, 24.0, Rgba::rgb(0, 0, 0), face, 0.0);
        SLANTED_GLYPH_FAILS.set(false);
        assert!(canvas.allocation_failed());
        let mut drawn = Canvas::new(100, 100).unwrap();
        styled_at(&mut drawn, "Italic", 4.0, 50.0, 24.0, Rgba::rgb(0, 0, 0), face, 0.0);
        assert!(!drawn.allocation_failed());
        assert!(drawn.pixmap().pixels().iter().any(|p| p.alpha() > 0));
    }

    /// A mask with letter-like strokes: solid and partly covered pixels, and empty rows and columns.
    fn mask(w: u32, h: u32) -> Pixmap {
        let mut pm = Pixmap::new(w, h).unwrap();
        for (x0, y0, x1, y1, a) in
            [(3, 2, 5, 18, 255u8), (5, 9, 14, 10, 255), (20, 4, 21, 5, 140), (24, 12, 27, 16, 255), (26, 2, 27, 3, 90)]
        {
            for y in y0..y1 {
                for x in x0..x1 {
                    if let Some(px) = pm.pixels_mut().get_mut((y * w + x) as usize) {
                        *px = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, a).unwrap();
                    }
                }
            }
        }
        pm
    }

    /// A spaced line's letters are counted once for each line and face, whatever its size or
    /// pixel density, and its width is as when they were counted for each query.
    #[test]
    fn spaced_widths_count_the_letters_once() {
        let face = Face::default();
        let n = letters_of("Rhein", face);
        assert_eq!((n, letters_of("Rhein", face)), (n, n));
        assert!(n >= 5, "{n}");
        let (plain, spaced) = (spaced_line_width("Rhein", 12.0, face, 0.0, 2.0), spaced_line_width("Rhein", 12.0, face, 1.0, 2.0));
        assert!((spaced - plain - 1.33 * 2.0 * (n - 1) as f32).abs() < 1e-3, "{plain} {spaced}");
        assert_eq!(spaced_line_width("Rhein", 30.0, face, 1.0, 2.0) - spaced_line_width("Rhein", 30.0, face, 0.0, 2.0), spaced - plain);
    }

    /// The distance transform gives what reading every pixel's distance to every letter pixel
    /// gives, at halos thinner than a pixel and wider than the mask.
    #[test]
    fn the_spread_is_the_direct_reading() {
        let m = mask(32, 22);
        for r in [0.3, 0.6, 1.0, 2.3, 4.5, 7.0, 40.0] {
            let (fast, direct) = (spread(&m, r).unwrap(), spread_direct(&m, r));
            let worst = fast.iter().zip(&direct).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-4, "r {r}: off by {worst}");
        }
        // An empty mask (no letters) spreads nothing, and a mask of one row or column works.
        assert!(spread(&Pixmap::new(9, 7).unwrap(), 3.0).unwrap().iter().all(|&c| c == 0.0));
        let line = mask(32, 1);
        assert_eq!(spread(&line, 2.0).unwrap().len(), 32);
    }

    /// Strokes thinner than a pixel (such as 4 pt text at 72 dpi on macOS and Windows, #3711)
    /// spread from a 1-pixel spine even when split across two adjacent columns or rows, while
    /// 1-pixel, non-monotone 2-pixel, multi-pixel, and >16-step ramps — and pinned glyph masks at
    /// 16..32 px — never add an extra seed.
    #[test]
    fn thin_strokes_below_half_coverage_spread_from_their_ridge_without_widening_thick_ones() {
        let with_pixels = |w: u32, h: u32, pts: &[(u32, u32, u8)]| {
            let mut pm = Pixmap::new(w, h).unwrap();
            for &(x, y, a) in pts {
                pm.pixels_mut()[(y * w + x) as usize] = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, a).unwrap();
            }
            pm
        };
        let seeds_of = |pm: &Pixmap| -> Vec<(usize, usize)> {
            let (w, h) = (pm.width() as usize, pm.height() as usize);
            let cover: Vec<f32> = pm.pixels().iter().map(|p| f32::from(p.alpha()) / 255.0).collect();
            (0..w * h).map(|i| (i % w, i / w)).filter(|&(x, y)| halo_seed(&cover, w, h, x, y)).collect()
        };
        let span = |out: &[f32], w: usize, row: usize| {
            let r = &out[row * w..(row + 1) * w];
            (r.iter().position(|&c| c >= 0.5).unwrap(), r.iter().rposition(|&c| c >= 0.5).unwrap())
        };
        // Vertical stem of total coverage 0.39..0.44 px (~0.20..0.22 per column when split 50/50
        // across cols 10 and 11): `halo_seed` picks col 11 alone (`c >= left && c > right`) and
        // both centred and split stems keep the same halo width.
        let split_pm = with_pixels(24, 12, &[(10, 4, 50), (11, 4, 50), (10, 5, 56), (11, 5, 56), (10, 6, 52), (11, 6, 52)]);
        assert_eq!(seeds_of(&split_pm), vec![(11, 4), (11, 5), (11, 6)]);
        let centred = spread(&with_pixels(24, 12, &[(10, 4, 100), (10, 5, 112), (10, 6, 104)]), 4.0).unwrap();
        let split = spread(&split_pm, 4.0).unwrap();
        let ((cl, cr), (sl, sr)) = (span(&centred, 24, 5), span(&split, 24, 5));
        assert_eq!(cr - cl, sr - sl);
        // Horizontal bar of total coverage 0.39..0.44 px split across rows 5 and 6 seeds row 6 alone.
        let bar_pm = with_pixels(24, 16, &[(9, 5, 50), (9, 6, 50), (10, 5, 56), (10, 6, 56), (11, 5, 52), (11, 6, 52)]);
        assert_eq!(seeds_of(&bar_pm), vec![(9, 6), (10, 6), (11, 6)]);
        let bar = spread(&bar_pm, 4.0).unwrap();
        let col: Vec<f32> = (0..16).map(|y| bar[y * 24 + 10]).collect();
        assert_eq!(col.iter().rposition(|&c| c >= 0.5).unwrap() - col.iter().position(|&c| c >= 0.5).unwrap(), cr - cl);
        // A dot split equally across 2 × 2 pixels keeps one seed pixel, like a centred dot.
        let dot_split_pm = with_pixels(20, 20, &[(10, 10, 25), (11, 10, 25), (10, 11, 25), (11, 11, 25)]);
        assert_eq!(seeds_of(&dot_split_pm), vec![(11, 11)]);
        let dot_centred = spread(&with_pixels(20, 20, &[(10, 10, 100)]), 4.0).unwrap();
        let dot_split = spread(&dot_split_pm, 4.0).unwrap();
        assert_eq!(span(&dot_centred, 20, 10).1 - span(&dot_centred, 20, 10).0, span(&dot_split, 20, 11).1 - span(&dot_split, 20, 11).0);
        // 1-pixel, non-monotone noisy 2-pixel, 2-pixel corner, and 5-pixel radial soft outer
        // fringes around `>= 0.5` strokes add no seed beyond `cover >= 0.5`.
        let bare = spread(&with_pixels(20, 20, &[(10, 10, 255)]), 3.0).unwrap();
        let fringed = spread(&with_pixels(20, 20, &[(10, 10, 255), (11, 10, 110), (9, 10, 80), (10, 9, 110), (11, 9, 90)]), 3.0).unwrap();
        assert_eq!(bare, fringed);
        let mut solid_stem = Vec::new();
        let mut noisy_fringe = Vec::new();
        for y in 6..=10u32 {
            solid_stem.push((10, y, 255u8));
            noisy_fringe.extend([(10, y, 255u8), (11, y, 45), (12, y, 75)]);
        }
        assert_eq!(seeds_of(&with_pixels(24, 18, &noisy_fringe)), seeds_of(&with_pixels(24, 18, &solid_stem)));
        let mut hard_box = Vec::new();
        let mut soft_box = Vec::new();
        for y in 6..=14u32 {
            for x in 10..=12u32 {
                hard_box.push((x, y, 255u8));
                soft_box.push((x, y, 255u8));
            }
            let end = if y == 6 || y == 14 { 115u8 } else { 255u8 };
            soft_box.extend([(9, y, (115u16 * u16::from(end) / 255) as u8), (8, y, (58u16 * u16::from(end) / 255) as u8)]);
            soft_box.extend([(13, y, (115u16 * u16::from(end) / 255) as u8), (14, y, (58u16 * u16::from(end) / 255) as u8)]);
        }
        let (hard_box_pm, soft_box_pm) = (with_pixels(24, 20, &hard_box), with_pixels(24, 20, &soft_box));
        assert_eq!(seeds_of(&soft_box_pm), seeds_of(&hard_box_pm));
        assert_eq!(span(&spread(&soft_box_pm, 4.0).unwrap(), 24, 10), span(&spread(&hard_box_pm, 4.0).unwrap(), 24, 10));
        let mut soft_disc = Pixmap::new(28, 28).unwrap();
        for y in 0..28u32 {
            for x in 0..28u32 {
                let d = ((x as f32 - 13.5).hypot(y as f32 - 13.5) - 3.0).max(0.0);
                let a = ((1.0 - d / 5.0).clamp(0.0, 1.0) * 255.0).round() as u8;
                soft_disc.pixels_mut()[(y * 28 + x) as usize] = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, a).unwrap();
            }
        }
        let solid_disc: Vec<(usize, usize)> =
            (0..28 * 28).filter(|&i| f32::from(soft_disc.pixels()[i].alpha()) / 255.0 >= 0.5).map(|i| (i % 28, i / 28)).collect();
        assert_eq!(seeds_of(&soft_disc), solid_disc);
        // A 24-pixel monotone outer ramp climbing into a solid stroke adds no seed, even past 16 steps.
        let mut long_solid = Vec::new();
        let mut long_ramp = Vec::new();
        for y in 4..=8u32 {
            long_solid.push((26, y, 255u8));
            long_ramp.push((26, y, 255u8));
            for i in 0..24u32 {
                long_ramp.push((2 + i, y, (20 + i * 4) as u8));
            }
        }
        assert_eq!(seeds_of(&with_pixels(30, 14, &long_ramp)), seeds_of(&with_pixels(30, 14, &long_solid)));
        // Pinned built-in Hack Regular glyph masks at 16, 24, and 32 px keep the exact `cover >= 0.5` seed set.
        static HACK: OnceLock<FontRef<'static>> = OnceLock::new();
        let hack = HACK.get_or_init(|| FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).unwrap());
        for px in [16.0f32, 24.0, 32.0] {
            let mut glyph_mask = Canvas::new(480, 64).unwrap();
            let sf = hack.as_scaled(super::em(hack, px));
            let base = 36.0 + (sf.ascent() + sf.descent()) / 2.0;
            let (glyphs, _, _) = super::shape("World Atlas 0123456789!?", px, hack, None);
            for (gf, id, x, _) in glyphs {
                if let Some(og) = gf.outline_glyph(id.with_scale_and_position(super::em(gf, px), ab_glyph::point(8.0 + x, base))) {
                    let bb = og.px_bounds();
                    og.draw(|gx, gy, cov| {
                        super::blend(
                            glyph_mask.pixels(),
                            (bb.min.x + gx as f32).floor() as i32,
                            (bb.min.y + gy as f32).floor() as i32,
                            Rgba::rgb(0, 0, 0),
                            cov,
                        );
                    });
                }
            }
            let pm = glyph_mask.pixmap();
            let (w, h) = (pm.width() as usize, pm.height() as usize);
            let half: Vec<(usize, usize)> =
                (0..w * h).filter(|&i| f32::from(pm.pixels()[i].alpha()) / 255.0 >= 0.5).map(|i| (i % w, i / w)).collect();
            assert!(!half.is_empty());
            assert_eq!(seeds_of(pm), half, "px {px}");
        }
    }

    /// A row longer than 65,536 pixels, whose last positions square past 32 bits, gives each
    /// pixel its least squared distance to the seeds, as reading every seed directly does. On a
    /// 64-bit host this checks the arithmetic only; the overflow it guards against is wasm32's
    /// (`u32` squares past 65,535 overflow there, as `checked_mul` shows below).
    #[test]
    fn the_distance_transform_takes_rows_past_65536_pixels() {
        let n = 70_000;
        let seeds = [3usize, 40_000, 65_600, 69_998];
        // Far from every seed, as `spread` marks the pixels the letters don't cover.
        let mut f = vec![1e20; n];
        for &p in &seeds {
            f[p] = 0.0;
        }
        assert_eq!(65_536u32.checked_mul(65_536), None);
        let mut edt = Edt::default();
        let out = edt.run(&f).to_vec();
        for q in (0..n).step_by(997).chain([65_535, 65_536, 65_537, n - 1]) {
            let direct = seeds.iter().map(|&p| (q as f64 - p as f64).powi(2)).fold(f64::INFINITY, f64::min);
            assert_eq!(out[q], direct, "q {q}");
        }
    }

    /// A halo grown far past what a map needs is drawn at most MAX_HALO_PX wide: a pixel past that
    /// reach from the letter, though within the halo's own width, is left as it was.
    #[test]
    fn a_huge_halo_is_bounded() {
        let label = |halo: Option<Rgba>, halo_width: Option<f32>| crate::PlacedLabel {
            text: "I".into(),
            x: 200.0,
            y: 170.0,
            size: 100.0,
            color: Rgba::rgb(0, 0, 0),
            halo,
            halo_width,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: Vec::new(),
            background: None,
        };
        // At 3 pixels a point: the letter's row through its middle (170 points down).
        let (w, row) = (3000usize, 510usize);
        let draw_at = |l: &crate::PlacedLabel| {
            let mut pm = Pixmap::new(w as u32, 1500).unwrap();
            crate::canvas::with_canvas(&mut pm, |c| draw(c, l, 3.0));
            pm.pixels().get(row * w..(row + 1) * w).unwrap().iter().map(|p| p.alpha()).collect::<Vec<u8>>()
        };
        let bare = draw_at(&label(None, None));
        let right = bare.iter().rposition(|&a| a > 0).expect("the letter crosses its middle row");
        // A 100 pt halo would reach 100 × 1.33 × 3 ≈ 400 pixels; it reaches MAX_HALO_PX (256).
        let haloed = draw_at(&label(Some(Rgba::rgb(255, 0, 0)), Some(100.0)));
        assert!(haloed[right + 200] > 0, "within the cap: painted");
        assert_eq!(haloed[right + 300], 0, "past the cap, within the halo's own width: left bare");
    }
}

#[cfg(test)]
mod coverage_tests {
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn synthetic_bold_exports_follow_the_baseline_once_as_text() {
        if std::env::var_os("RUSTGIS_BOLD_EXPORT_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::coverage_tests::synthetic_bold_exports_follow_the_baseline_once_as_text", "--nocapture"])
                .env("RUSTGIS_BOLD_EXPORT_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        assert!(crate::fonts::bold_is_synthetic());
        for curved in [false, true] {
            for angle in [0.0, std::f32::consts::FRAC_PI_2] {
                let mut label = crate::tests::label("A", 100.0, None, 0.0);
                (label.y, label.size, label.bold, label.font) = (100.0, 30.0, true, Some(u16::MAX));
                let thick = super::thickening(&label, label.size * 1.33);
                assert!(thick > 0.0, "an unavailable family uses synthetic-bold fallback");
                if curved {
                    label.glyphs = vec![crate::LabelGlyph { text: "A".into(), dx: 0.0, dy: 0.0, angle }];
                } else {
                    label.angle = Some(angle);
                }
                let mut canvas = crate::Canvas::recording(200, 200).unwrap();
                super::draw(&mut canvas, &label, 1.0);
                let (_, _, items) = canvas.into_drawing().unwrap().finish();
                let runs: Vec<_> =
                    items.iter().filter_map(|item| if let crate::vector::Item::Glyphs(run) = item { Some(run) } else { None }).collect();
                assert_eq!(runs.len(), 2);
                let (dx, dy) = (runs[1].transform.tx - runs[0].transform.tx, runs[1].transform.ty - runs[0].transform.ty);
                assert!((dx - thick * angle.cos()).abs() < 1e-3 && (dy - thick * angle.sin()).abs() < 1e-3);
                assert!(!runs[0].decorative && runs[1].decorative, "the extra visual strike does not duplicate accessible text");
            }
        }
    }

    /// The boxes a label's line ends by hold the second strike of a synthetic bold too (#4825).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn letter_boxes_hold_a_synthetic_bolds_second_strike() {
        if std::env::var_os("RUSTGIS_BOLD_BOXES_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::coverage_tests::letter_boxes_hold_a_synthetic_bolds_second_strike", "--nocapture"])
                .env("RUSTGIS_BOLD_BOXES_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the child ran no test");
            return;
        }
        for bold in [false, true] {
            let mut label = crate::tests::label("l", 100.0, None, 0.0);
            (label.y, label.size, label.bold, label.halo) = (100.0, 72.0, bold, None);
            assert_eq!(super::thickening(&label, label.size * 1.33) > 1.0, bold);
            let mut pm = crate::Canvas::new(200, 200).unwrap();
            super::draw(&mut pm, &label, 1.0);
            let inked = pm.pixels().pixels().iter().enumerate().filter(|(_, p)| p.alpha() > 127).map(|(i, _)| i % 200);
            let ink = inked.max().unwrap() as f32 + 1.0;
            let boxes = crate::boxes_extent(&super::letter_boxes(&label)).unwrap()[2] + label.center_x();
            assert!((ink - boxes).abs() < 1.0, "bold {bold}: ink to {ink}, boxes to {boxes}");
        }
    }

    /// Large letters slanted by hand are solid: every row of an "I"'s stem has a fully covered
    /// pixel (rows that fell between pixels used to come out lighter, in stripes).
    #[test]
    fn slanted_letters_have_no_stripes() {
        use super::{Face, styled_at};
        use rustgis_map::Rgba;
        let mut pm = tiny_skia::Pixmap::new(200, 200).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        let face = Face { italic: true, ..Face::default() };
        crate::canvas::with_canvas(&mut pm, |c| styled_at(c, "I", 60.0, 100.0, 120.0, Rgba::rgb(0, 0, 0), face, 0.0));
        let rows: Vec<u8> =
            (0..200).filter_map(|y| (0..200).map(|x| pm.pixel(x, y).unwrap().red()).min().filter(|darkest| *darkest < 128)).collect();
        assert!(rows.len() > 60, "a tall stem: {} rows", rows.len());
        // The stem's inner rows (not its top and foot, which antialias).
        let inner = &rows[3..rows.len() - 3];
        assert!(inner.iter().all(|d| *d < 8), "{inner:?}");
    }

    #[test]
    fn knows_which_characters_it_can_draw() {
        // Which scripts are covered depends on the fonts this computer has (a system font may
        // cover Arabic); Latin always is, and a private-use character never is.
        for bold in [false, true] {
            assert!(super::covers("Syria", bold));
            assert!(super::covers("Türkiye Ελλάδα Беларусь", bold));
            assert!(!super::covers("Syria \u{10FFFD}", bold));
            // Invisible characters don't need a glyph.
            assert!(super::covers("Syria\u{200B}\u{FE0F}\u{E0100}", bold));
        }
    }

    #[test]
    fn draws_nothing_for_characters_no_font_has() {
        // A private-use character has no glyph anywhere: it used to come out as a .notdef box.
        let mut pm = tiny_skia::Pixmap::new(80, 40).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            super::text_at(c, "\u{10FFFD}\u{10FFFD}", 40.0, 20.0, 24.0, rustgis_map::Rgba::rgb(0, 0, 0), false, super::Align::Center, true)
        });
        assert!(pm.pixels().iter().all(|p| p.alpha() == 0), "a missing-glyph box was drawn");
        assert_eq!(super::measure("\u{10FFFD}", 10.0, false), 0.0);
    }

    #[test]
    fn falls_back_to_an_installed_cjk_font() {
        use crate::fonts::{CjkRegion, cjk_font};
        use ab_glyph::Font;
        // Only meaningful on a computer with a CJK font (Windows has Microsoft YaHei).
        if cjk_font(CjkRegion::SimplifiedChinese).is_none() {
            return;
        }
        for bold in [false, true] {
            assert!(super::covers("碑林区", bold));
            assert!(super::covers("Mixed 中英 label", bold));
        }
        // The fallback glyphs take up room, so CJK labels are measured and centred correctly.
        assert!(super::measure("Mixed 中英 label", 10.0, false) > super::measure("Mixed  label", 10.0, false) + 10.0);
        // And the fallback glyphs are drawn, not just measured.
        let Some(ch) = "碑林区".chars().find(|&c| {
            let (Some(label), Some(cjk)) = (super::font(false), super::installed_cjk(CjkRegion::SimplifiedChinese)) else { return false };
            label.glyph_id(c).0 == 0 && cjk.glyph_id(c).0 != 0
        }) else {
            return;
        };
        let mut pm = tiny_skia::Pixmap::new(80, 40).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            super::text_at(c, &ch.to_string(), 40.0, 20.0, 24.0, rustgis_map::Rgba::rgb(0, 0, 0), false, super::Align::Center, false)
        });
        assert!(pm.pixels().iter().any(|p| p.alpha() > 0), "the fallback glyph was not drawn");
    }

    /// Downloaded coverage must supplement an installed face rather than hide its extra letters.
    #[test]
    fn downloaded_script_keeps_installed_glyphs_available() {
        use ab_glyph::FontRef;
        use std::sync::OnceLock;
        static PRIMARY: OnceLock<FontRef<'static>> = OnceLock::new();
        static DOWNLOADED: OnceLock<FontRef<'static>> = OnceLock::new();
        static INSTALLED: OnceLock<FontRef<'static>> = OnceLock::new();
        let primary = PRIMARY.get_or_init(|| FontRef::try_from_slice(include_bytes!("../testdata/test-cff.otf")).unwrap());
        let downloaded = DOWNLOADED.get_or_init(|| FontRef::try_from_slice(include_bytes!("../testdata/test-fallback.otf")).unwrap());
        let installed = INSTALLED.get_or_init(|| FontRef::try_from_slice(include_bytes!("../testdata/test-latin-catalog.otf")).unwrap());
        let select = |c| {
            super::glyph_with_script_faces(c, primary, None, |_, from_download| Some(if from_download { downloaded } else { installed }))
        };
        assert!(std::ptr::eq(select('ə').unwrap().0, downloaded), "downloaded glyphs keep priority");
        let found = select('Ư').expect("the installed script face must remain available after a download");
        assert!(std::ptr::eq(found.0, installed), "the installed script face must remain available after a download");
    }

    /// An installed Japanese probe glyph must not hide a downloaded face's other kana.
    #[test]
    fn downloaded_cjk_fills_a_partial_installed_face() {
        use crate::fonts::CjkRegion;
        use ab_glyph::FontRef;
        use std::sync::OnceLock;
        static PARTIAL: OnceLock<FontRef<'static>> = OnceLock::new();
        static COMPLETE: OnceLock<FontRef<'static>> = OnceLock::new();
        let partial = PARTIAL.get_or_init(|| FontRef::try_from_slice(include_bytes!("../testdata/test-fallback.otf")).unwrap());
        let complete = COMPLETE.get_or_init(|| FontRef::try_from_slice(include_bytes!("../testdata/test-latin-catalog.otf")).unwrap());
        let select = |c| {
            super::cjk_glyph(c, None, |region| if region == CjkRegion::Japanese { [Some(partial), Some(complete)] } else { [None, None] })
        };
        assert!(std::ptr::eq(select('あ').unwrap().0, partial), "the installed glyph keeps priority");
        assert!(std::ptr::eq(select('か').expect("the downloaded face supplies the missing kana").0, complete));
    }

    /// Traditional Chinese is the last face tried for every script, so on the desktop a character
    /// another face has (a kanji only the Japanese face has, say) is drawn by that face as before.
    #[test]
    fn traditional_chinese_is_the_last_cjk_face_tried() {
        use crate::fonts::CjkRegion::{Japanese as Jp, Korean as Kr, SimplifiedChinese as Sc, TraditionalChinese as Tc};
        assert_eq!(super::cjk_order('\u{6F22}'), [Sc, Jp, Kr, Tc]);
        assert_eq!(super::cjk_order('\u{304B}'), [Jp, Sc, Kr, Tc]);
        assert_eq!(super::cjk_order('\u{D55C}'), [Kr, Sc, Jp, Tc]);
    }

    /// In the browser, CJK text with no face to draw it is noted by script, for the web app to
    /// download one, and taken once; other text notes nothing. Ideographs then try the downloaded
    /// face of the interface's region first. Like the test below, it runs in a process of its own
    /// with no installed CJK face; two copies of egui's icon face stand in for downloaded ones.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn notes_missing_cjk_and_prefers_the_interface_face() {
        if std::env::var_os("RUSTGIS_TEST_NO_INSTALLED_CJK").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::coverage_tests::notes_missing_cjk_and_prefers_the_interface_face", "--nocapture"])
                .env("RUSTGIS_TEST_NO_INSTALLED_CJK", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
            return;
        }
        use crate::fonts::{CjkRegion, CjkScript, add_downloaded_cjk_font, font_generation, prefer_downloaded_cjk, take_missing_cjk};
        let _ = take_missing_cjk();
        super::measure("Taipei 101", 10.0, false);
        assert_eq!(take_missing_cjk(), vec![], "no CJK text, nothing noted");
        super::measure("Taipei\u{3000}101", 10.0, false);
        assert_eq!(take_missing_cjk(), vec![], "the ideographic space draws nothing and needs no face");
        super::measure("臺北 たいぺい 타이베이", 10.0, false);
        assert_eq!(take_missing_cjk(), vec![CjkScript::Han, CjkScript::Kana, CjkScript::Hangul]);
        assert_eq!(take_missing_cjk(), vec![], "taken once");

        let icons = epaint_default_fonts::EGUI_ICONS;
        assert!(add_downloaded_cjk_font(CjkRegion::SimplifiedChinese, icons.to_vec()).is_ok());
        assert!(add_downloaded_cjk_font(CjkRegion::TraditionalChinese, icons.to_vec()).is_ok());
        let label = super::font(false).unwrap();
        let drawn_by = |region| {
            let (face, _) = super::glyph('\u{E618}', label, None).unwrap();
            std::ptr::eq(face, super::downloaded_cjk(region).unwrap())
        };
        assert!(drawn_by(CjkRegion::SimplifiedChinese), "the renderer's own order puts Simplified Chinese first");
        let generation = font_generation();
        prefer_downloaded_cjk(Some(CjkRegion::TraditionalChinese));
        assert!(drawn_by(CjkRegion::TraditionalChinese));
        assert!(font_generation() > generation, "widths cached before are measured again");
        prefer_downloaded_cjk(None);
        assert!(drawn_by(CjkRegion::SimplifiedChinese));
    }

    /// Uses the real tile filter, marker cache, raster drawing and PDF glyph-run path. It runs
    /// without host fonts in its own process so a late fallback is load-bearing everywhere.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn late_script_fonts_reach_tiles_markers_raster_and_pdf() {
        use super::{Canvas, Rgba};
        if std::env::var_os("RUSTGIS_TEST_NO_INSTALLED_CJK").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::coverage_tests::late_script_fonts_reach_tiles_markers_raster_and_pdf", "--nocapture"])
                .env("RUSTGIS_TEST_NO_INSTALLED_CJK", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
        use crate::fonts::{ScriptFont, add_downloaded_script_font, take_missing_scripts};
        let tile = || rustgis_tiles::Label {
            text: "অ".into(),
            x: 20.0,
            y: 20.0,
            size: 12.0,
            color: [0, 0, 0, 255],
            halo: None,
            bold: false,
            italic: false,
            letter_spacing: 0.0,
            max_width: 0.0,
            justify: 0.0,
            priority: 0.0,
            anchor: [0.0, 0.0],
            offset: [0.0, 0.0],
            angle: None,
            icon: None,
            collide: Default::default(),
        };
        let _ = take_missing_scripts();
        let _ = crate::approximations::take();
        assert!(crate::tiles::tile_label(tile()).is_none());
        assert!(take_missing_scripts().contains(&ScriptFont::Bengali), "tile filtering must request its missing font");
        let marker = rustgis_map::Glyph::new('অ', "");
        assert!(crate::glyphs::shape(marker).is_none(), "cache an initial missing marker");
        let _ = crate::approximations::take();
        let before = super::measure("অ", 12.0, false);
        assert!(crate::approximations::take().is_empty(), "measurement alone is not an output loss");
        let bytes = include_bytes!("../testdata/test-fallback.otf");
        for script in [ScriptFont::Latin, ScriptFont::Arabic, ScriptFont::Bengali, ScriptFont::Lao] {
            assert!(add_downloaded_script_font(script, bytes.to_vec()).is_ok());
        }
        assert!(super::measure("অ", 12.0, false) > before, "invalidate widths measured without the font");
        assert!(crate::tiles::tile_label(tile()).is_some());
        assert!(crate::glyphs::shape(marker).is_some(), "invalidate the pre-download marker cache");
        let text = "əঅກی";
        assert!(super::covers(text, false));
        for c in text.chars() {
            let mut canvas = Canvas::new(32, 32).unwrap();
            super::text_at(&mut canvas, &c.to_string(), 2.0, 16.0, 20.0, Rgba::new(0, 0, 0, 255), false, super::Align::Left, false);
            assert!(canvas.into_pixmap().pixels().iter().any(|p| p.alpha() != 0), "{c}: no raster ink");
        }
        let draw = || {
            let mut canvas = Canvas::recording(128, 32).unwrap();
            super::text_at(&mut canvas, text, 2.0, 16.0, 20.0, Rgba::new(0, 0, 0, 255), false, super::Align::Left, false);
            canvas.into_drawing().unwrap()
        };
        let (_, _, items) = draw().finish();
        let written: String = items
            .iter()
            .filter_map(|item| match item {
                crate::vector::Item::Glyphs(run) => Some(run),
                _ => None,
            })
            .flat_map(|run| run.glyphs.iter().map(|g| g.ch))
            .collect();
        assert_eq!(written, text, "vector export must retain the actual Unicode text");
        let pages = [crate::pdf::Page::drawing(draw(), 64.0, 16.0)];
        let (pdf, outlined) = crate::pdf::write_with(&pages, "Fallback", crate::pdf::Options::default());
        assert!(outlined.is_empty(), "{outlined:?}");
        let maps: String = crate::pdf::tests::objects(&pdf)
            .iter()
            .map(|(_, body)| String::from_utf8_lossy(body).into_owned())
            .filter(|body| body.contains("beginbfchar"))
            .collect();
        for c in text.chars() {
            assert!(maps.contains(&format!("<{:04X}>", u32::from(c))), "{c}: missing PDF Unicode map");
        }
        assert!(crate::approximations::take().is_empty(), "covered text must not report a missing-glyph loss");
    }

    /// In the browser no CJK font is installed: the face the web app downloads is checked, kept
    /// once a region and handed back to share, and draws what the label font lacks, in exports and
    /// the layout view; widths measured before it arrived are measured again. The test runs in a
    /// process of its own with no installed CJK face and the built-in label font, so it checks the
    /// same on every machine and its faces reach no other test. egui's icon face stands in for a
    /// downloaded one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn draws_with_a_downloaded_face_where_none_is_installed() {
        if std::env::var_os("RUSTGIS_TEST_NO_INSTALLED_CJK").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::coverage_tests::draws_with_a_downloaded_face_where_none_is_installed", "--nocapture"])
                .env("RUSTGIS_TEST_NO_INSTALLED_CJK", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
            return;
        }
        use crate::fonts::{CjkRegion, add_downloaded_cjk_font, downloaded_cjk_font, font_generation};
        use epaint_default_fonts::{EGUI_ICONS, HACK_REGULAR};
        let icon = "\u{E618}";
        assert!(!super::covers(icon, false), "the built-in label font has no icons");
        let (before, added) = (super::measure(icon, 10.0, false), font_generation());
        let letters = super::letters_of("\u{E618}\u{E618}", super::Face::default());
        assert!(add_downloaded_cjk_font(CjkRegion::Japanese, b"not a font".to_vec()).is_err());
        assert!(downloaded_cjk_font(CjkRegion::Japanese).is_none());
        assert_eq!(add_downloaded_cjk_font(CjkRegion::Japanese, EGUI_ICONS.to_vec()), Ok(EGUI_ICONS), "the kept bytes are shared");
        assert_eq!(font_generation(), added + 1);
        assert_eq!(add_downloaded_cjk_font(CjkRegion::Japanese, HACK_REGULAR.to_vec()), Err(HACK_REGULAR.to_vec()), "one face a region");
        assert_eq!(font_generation(), added + 1);
        assert!(super::covers(icon, false));
        let spaced = super::letters_of("\u{E618}\u{E618}", super::Face::default());
        assert!(spaced > letters, "a letter count shaped before the face arrived was kept: {letters} then {spaced}");
        assert!(super::measure(icon, 10.0, false) > before, "a width cached before the face arrived was kept");
        let mut pm = tiny_skia::Pixmap::new(80, 40).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| {
            super::text_at(c, icon, 40.0, 20.0, 24.0, rustgis_map::Rgba::rgb(0, 0, 0), false, super::Align::Center, false)
        });
        assert!(pm.pixels().iter().any(|p| p.alpha() > 0), "the downloaded face's glyph was not drawn");
    }

    /// A text asking for a serif (#517) where none is installed is drawn in the label font, slanted
    /// as before for italic: nothing goes blank, and the result is the same on every machine.
    #[test]
    fn a_missing_serif_draws_in_the_sans() {
        use super::{Face, face_in, font};
        for bold in [false, true] {
            for italic in [false, true] {
                let (f, slant) = face_in(Face { bold, italic, serif: true, family: None }, None).unwrap();
                assert!(std::ptr::eq(f, font(bold).unwrap()) && slant == italic);
            }
        }
    }

    /// The serif's faces picked for each style, a character it lacks taken from the sans, and that
    /// glyph slanted in a real italic, with faces of the test's own (egui's bundled Hack as the
    /// serif's regular, Ubuntu Light as its italic): run on every machine, serif installed or not.
    #[test]
    fn serif_faces_are_picked_and_fall_back() {
        use super::{Face, SerifFaces, face_in, leans, shape};
        use ab_glyph::{Font, FontRef};
        let parse = |b: &'static [u8]| FontRef::try_from_slice(b).unwrap();
        let faces: &'static SerifFaces =
            Box::leak(Box::new((parse(epaint_default_fonts::HACK_REGULAR), None, Some(parse(epaint_default_fonts::UBUNTU_LIGHT)), None)));
        let (regular, italic) = (&faces.0, faces.2.as_ref().unwrap());
        let pick = |bold, it| face_in(Face { bold, italic: it, serif: true, family: None }, Some(faces)).unwrap();
        let is = |(f, slant): (&FontRef, bool), g: &FontRef, s: bool| std::ptr::eq(f, g) && slant == s;
        assert!(is(pick(false, false), regular, false));
        assert!(is(pick(false, true), italic, false), "the real italic, not slanted");
        // No bold file: the regular; no bold italic: the regular, slanted.
        assert!(is(pick(true, false), regular, false));
        assert!(is(pick(true, true), regular, true));
        // A sans text never takes them.
        assert!(!std::ptr::eq(face_in(Face::default(), Some(faces)).unwrap().0, regular));
        // A character the serif lacks and the sans has: drawn from the sans.
        let sans = italic;
        let c = ('\u{100}'..='\u{2FFF}').find(|&c| regular.glyph_id(c).0 == 0 && sans.glyph_id(c).0 != 0).expect("a character Hack lacks");
        let (glyphs, _, _) = shape(&format!("a{c}"), 24.0, regular, Some(sans));
        assert!(glyphs.len() == 2 && std::ptr::eq(glyphs[1].0, sans), "{c:?} left out");
        // In a real italic, a glyph from another face leans; the italic's own don't.
        let it = Face { italic: true, serif: true, ..Face::default() };
        assert!(!leans(it, italic, false, italic) && leans(it, italic, false, regular));
        assert!(!leans(Face { serif: true, ..Face::default() }, regular, false, sans), "upright text stays upright");
    }

    /// A label in an installed family is drawn in its face, parsed once; a family that isn't
    /// installed is drawn in the label font.
    #[test]
    fn a_label_is_drawn_in_its_installed_family() {
        use super::{Face, family_font, measure, measure_in, shape};
        use crate::families::{Family, InstalledFace};
        // Hack, a monospaced face, as an installed family: every letter as wide.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Hack-Regular.ttf");
        std::fs::write(&path, epaint_default_fonts::HACK_REGULAR).unwrap();
        let fam = Family {
            name: "Hack".into(),
            listed: true,
            faces: vec![InstalledFace { path, index: 0, weight: 400, italic: false, width: crate::families::NORMAL_WIDTH }],
            serif: false,
        };
        let (f, slanted) = family_font(&fam, Face::default()).unwrap();
        assert_eq!(shape("iiii", 20.0, f, None).1, shape("MMMM", 20.0, f, None).1);
        assert!(std::ptr::eq(f, family_font(&fam, Face::default()).unwrap().0), "parsed once");
        assert!(!slanted && family_font(&fam, Face { italic: true, ..Face::default() }).unwrap().1, "no italic face: slanted");
        // A family that isn't installed measures and draws as the label font.
        let missing = Face { family: Some(u16::MAX), ..Face::default() };
        assert_eq!(measure_in("Winterthur", 12.0, missing), measure("Winterthur", 12.0, false));
    }

    /// With a serif installed (Georgia on Windows, Times on macOS, Noto or DejaVu Serif on Linux),
    /// a text asking for it is drawn in it, and italic in the family's italic face, not slanted
    /// by hand; the sans is untouched.
    #[test]
    fn an_installed_serif_is_drawn() {
        use super::{Face, face_font, font};
        let Some(serif) = super::serif() else { return };
        let (f, slant) = face_font(Face { serif: true, ..Face::default() }).unwrap();
        assert!(std::ptr::eq(f, &serif.0) && !slant);
        let (sans, _) = face_font(Face::default()).unwrap();
        assert!(std::ptr::eq(sans, font(false).unwrap()));
        if let Some(italic) = &serif.2 {
            let (it, slant) = face_font(Face { italic: true, serif: true, ..Face::default() }).unwrap();
            assert!(std::ptr::eq(it, italic) && !slant);
        }
        // The same words in the serif and the sans draw differently.
        let draw = |face: Face| {
            let mut pm = tiny_skia::Pixmap::new(300, 40).unwrap();
            crate::canvas::with_canvas(&mut pm, |c| {
                super::styled_at(c, "Rio Amazonas", 2.0, 20.0, 24.0, rustgis_map::Rgba::rgb(0, 0, 0), face, 0.0)
            });
            pm.data().to_vec()
        };
        assert_ne!(draw(Face { serif: true, ..Face::default() }), draw(Face::default()));
        // A character the serif lacks and the label font has is drawn from the label font, not
        // left out.
        use ab_glyph::Font;
        let sans = font(false).unwrap();
        let lacking = ('\u{2190}'..='\u{2BFF}').find(|&c| serif.0.glyph_id(c).0 == 0 && sans.glyph_id(c).0 != 0);
        if let Some(c) = lacking {
            let (glyphs, _, _) = super::shape(&c.to_string(), 24.0, &serif.0, super::sans_beside(&serif.0, Face::default()));
            assert!(glyphs.len() == 1 && std::ptr::eq(glyphs[0].0, sans), "{c:?} left out");
        }
    }
}
