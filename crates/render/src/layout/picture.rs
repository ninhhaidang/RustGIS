//! A layout picture that draws no image: its grey box, named for its file, which pictures draw
//! one, and the notices that say so.

use super::*;
use rustgis_data::loss::{LossCode, Note};
use rustgis_map::layout::{PictureClip, picture_file_name, picture_source_kept};

/// The most pixels a side a layout picture's image may declare and still be drawn.
pub const PICTURE_MAX_DECLARED: u32 = crate::picture::MAX_DECLARED;
/// The most memory, in MiB, a layout picture's image may take once decoded and still be drawn.
pub const PICTURE_MAX_DECODED_MB: u64 = crate::picture::MAX_ALLOC >> 20;

/// Layout pictures named in a notice, before "and N more"; and the characters of a picture's
/// name or file name a notice shows before cutting it with "…".
const NAMED: usize = 10;
const NAME_CHARS: usize = 100;

/// Whether a layout picture's image draws: the answer the page, its notices and the commands go
/// by. Decoded once while it is unchanged, through the cache the page draws from.
pub fn picture_draws(image: &str) -> bool {
    crate::picture::decoded(image).is_some()
}

/// The file name a picture's grey box says, when it has a file it keeps (never its folders);
/// none, and the box says "Picture", otherwise.
fn picture_label(source: Option<&str>) -> Option<&str> {
    source.filter(|s| picture_source_kept(s)).and_then(picture_file_name)
}

/// `name` as it fits in `room`, measured by [`text::measure`] at `size`: whole when it fits, else
/// the longest start of it, whole characters, that fits with "…" after it, else "…" alone.
pub(super) fn fitted_name(name: &str, room: f32, size: f32) -> String {
    let fits = |s: &str| text::measure(s, size, false) <= room;
    if fits(name) {
        return name.to_string();
    }
    // The byte offset each start of `n` characters ends at; found by halving over the count.
    let ends: Vec<usize> = name.char_indices().map(|(i, _)| i).collect();
    let with_dots = |n: usize| format!("{}…", ends.get(n).and_then(|&end| name.get(..end)).unwrap_or(name));
    let (mut lo, mut hi) = (0, ends.len().saturating_sub(1));
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if fits(&with_dots(mid)) { lo = mid } else { hi = mid - 1 }
    }
    with_dots(lo)
}

/// A picture's grey box with no image to draw: "Picture" in it as [`placeholder`] draws it for a
/// picture with no file name ([`picture_label`]), else its file's name cut to the box, 2 pt in
/// from each side, whatever the name.
pub(super) fn draw_picture_box(pm: &mut Canvas, r: Rect, source: Option<&str>, ppp: f64) {
    match picture_label(source) {
        None => placeholder(pm, r, "Picture", ppp),
        Some(name) => {
            // `placeholder` draws its label 10 × 1.33 × `ppp` pixels tall, which text::measure
            // measures at 10 × `ppp`.
            let room = r.width() - 4.0 * ppp as f32;
            placeholder(pm, r, &fitted_name(name, room, 10.0 * ppp as f32), ppp);
        }
    }
}

/// The shape a picture cut to `clip` (#5200) fills in its box `r` (pixels), and its outline: the
/// largest circle centred in the box, the ellipse filling it, or the box with its corners rounded
/// by `radius` pixels (at most half its shorter side; square corners at 0 or less). None for a
/// rectangle, which isn't cut.
pub(crate) fn picture_clip_shape(r: Rect, clip: PictureClip, radius: f32) -> Option<(Rect, tiny_skia::Path)> {
    let shape = match clip {
        PictureClip::Rectangle => return None,
        PictureClip::Circle => {
            let d = r.width().min(r.height());
            Rect::from_xywh(r.x() + (r.width() - d) / 2.0, r.y() + (r.height() - d) / 2.0, d, d)?
        }
        PictureClip::Ellipse | PictureClip::Rounded => r,
    };
    let path = match clip {
        PictureClip::Rounded => rounded_rect(shape, radius).unwrap_or_else(|| PathBuilder::from_rect(shape)),
        _ => PathBuilder::from_oval(shape)?,
    };
    Some((shape, path))
}

/// Draws a picture's image `img` in its box (`x`, `y`, `w`, `h`, pixels): whole and centred in it,
/// as pictures always drew, unless cut to `clip` (#5200), when it covers the shape, centred and
/// cut, never stretched. A canvas that records keeps the image's own pixels inside a clip path, so
/// a PDF or SVG cuts the image itself rather than holding a picture of it cut; one that draws
/// pixels fills the shape with the image, leaving what is under it outside the shape as it was.
/// False when a cut picture couldn't be recorded, for want of memory, and nothing is drawn.
#[must_use]
pub(super) fn draw_picture(
    pm: &mut Canvas,
    (x, y, ew, eh): (f32, f32, f32, f32),
    img: &Pixmap,
    (clip, radius): (PictureClip, f32),
) -> bool {
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let quality = tiny_skia::FilterQuality::Bilinear;
    let Some((shape, path)) = Rect::from_xywh(x, y, ew, eh).and_then(|r| picture_clip_shape(r, clip, radius)) else {
        // Uncut (or with no box to cut): from the box as given, as before.
        let s = (ew / iw).min(eh / ih);
        let (dw, dh) = (iw * s, ih * s);
        let t = Transform::from_row(s, 0.0, 0.0, s, x + (ew - dw) / 2.0, y + (eh - dh) / 2.0);
        pm.draw_pixmap(0, 0, img.as_ref(), &PixmapPaint { quality, ..PixmapPaint::default() }, t, None);
        return true;
    };
    let s = (shape.width() / iw).max(shape.height() / ih);
    let (dw, dh) = (iw * s, ih * s);
    let (dx, dy) = (shape.x() + (shape.width() - dw) / 2.0, shape.y() + (shape.height() - dh) / 2.0);
    if !pm.is_recording() {
        let at = Transform::from_row(s, 0.0, 0.0, s, dx, dy);
        let pattern = tiny_skia::Pattern::new(img.as_ref(), tiny_skia::SpreadMode::Pad, quality, 1.0, at);
        let paint = tiny_skia::Paint { shader: pattern, anti_alias: true, ..tiny_skia::Paint::default() };
        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        return true;
    }
    // Recorded on a canvas no larger than the part of the shape on this one, placed inside the
    // clip path: a shape far larger than the page asks for no more than the page (#5200).
    let bounds = (shape.x(), shape.y(), shape.width(), shape.height());
    super::swatch::composited_cut(pm, bounds, Some(path), 1.0, |c, (left, top)| {
        let at = Transform::from_row(s, 0.0, 0.0, s, dx - left, dy - top);
        c.draw_pixmap(0, 0, img.as_ref(), &PixmapPaint { quality, ..PixmapPaint::default() }, at, None);
    })
}

/// [`draw_picture_box`] for a picture cut to `clip` (#5200): its grey box cut to the shape, as its
/// image would be. False when the picture it is cut in couldn't be allocated, and nothing is drawn.
#[must_use]
pub(super) fn draw_cut_picture_box(pm: &mut Canvas, r: Rect, source: Option<&str>, ppp: f64, (clip, radius): (PictureClip, f32)) -> bool {
    let Some((shape, path)) = picture_clip_shape(r, clip, radius) else {
        draw_picture_box(pm, r, source, ppp);
        return true;
    };
    let bounds = (shape.x(), shape.y(), shape.width(), shape.height());
    super::swatch::composited_cut(pm, bounds, Some(path), 1.0, |c, (left, top)| {
        if let Some(moved) = Rect::from_xywh(r.x() - left, r.y() - top, r.width(), r.height()) {
            draw_picture_box(c, moved, source, ppp);
        }
    })
}

/// Why a layout picture is drawn as a grey box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PictureLoss {
    /// Its image is empty.
    NoImage,
    /// Its image doesn't draw: damaged, or too large (over [`PICTURE_MAX_DECLARED`] pixels a side,
    /// or over [`PICTURE_MAX_DECODED_MB`] MiB once decoded).
    Undrawable,
    /// A north arrow's own SVG (#4308) doesn't draw, so the arrow is drawn as the built-in one:
    /// a file that isn't an SVG, or over [`crate::NORTH_SVG_BYTES`].
    NorthSvg,
}

/// A layout picture [`pictures_not_drawn`] finds drawn as a grey box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureGap {
    pub id: u32,
    pub name: String,
    /// The name of the layout it is in, when a notice names it (a report's, which draws several).
    pub layout: Option<String>,
    /// The name of the file it was read from, when it keeps one; never its folders.
    pub file: Option<String>,
    pub why: PictureLoss,
    /// What is wrong with a north arrow's SVG, after "its image" ([`crate::MarkerRefusal::what`]).
    pub reason: Option<String>,
}

/// The visible pictures of `layout` whose image doesn't draw ([`picture_draws`]), drawn as a grey
/// box, and the north arrows whose SVG doesn't, drawn as the built-in arrow, in the order of its
/// elements. A hidden picture draws nothing and isn't listed, nor is one with none of its box on
/// the page ([`on_page`], the test legend pictures are checked by):
/// the page shows none of its grey box.
pub fn pictures_not_drawn(layout: &Layout, maps: &[Map]) -> Vec<PictureGap> {
    // Where the page draws each picture: an anchored one is where its frame shows its place, and
    // not on the page where it doesn't (#3925).
    let layout = &*super::anchored_page(layout, maps);
    // An arrow is turned by its frame's bearing too, which the element's box doesn't show.
    let shows = |e: &rustgis_map::layout::Element| match e.kind {
        ElementKind::NorthArrow { .. } => super::north::may_show((e.x, e.y, e.w, e.h), (layout.width, layout.height)),
        _ => on_page(layout, e),
    };
    let gaps = layout.elements.iter().filter(|e| e.visible && shows(e)).filter_map(|e| {
        if let ElementKind::NorthArrow { svg: Some(text), fill, outline, .. } = &e.kind {
            let Err(why) = crate::picture::north_svg(text, *fill, *outline) else { return None };
            let reason = match why {
                crate::MarkerRefusal::TooManyBytes => format!("is over {} KiB", crate::NORTH_SVG_BYTES >> 10),
                crate::MarkerRefusal::NotAnImage => "isn't an SVG RustGIS reads".to_string(),
                why => why.what().to_string(),
            };
            return Some(PictureGap {
                id: e.id,
                name: e.name.clone(),
                layout: None,
                file: None,
                why: PictureLoss::NorthSvg,
                reason: Some(reason),
            });
        }
        let ElementKind::Picture { image, .. } = &e.kind else { return None };
        if picture_draws(image) {
            return None;
        }
        let why = if image.trim().is_empty() { PictureLoss::NoImage } else { PictureLoss::Undrawable };
        let file = e.kind.picture_source().and_then(picture_file_name).map(String::from);
        Some(PictureGap { id: e.id, name: e.name.clone(), layout: None, file, why, reason: None })
    });
    gaps.collect()
}

/// `s` as a notice shows it: its first [`NAME_CHARS`] characters, with "…" after them when it
/// has more.
pub(super) fn notice_cut(s: &str) -> String {
    match s.char_indices().nth(NAME_CHARS) {
        Some((end, _)) => format!("{}…", s.get(..end).unwrap_or(s)),
        None => s.to_string(),
    }
}

/// How a notice says to give a picture its image again: in the browser, which has no file paths,
/// by its image; elsewhere, from its file, by the command and, for the app's user, by its button.
const WAY_BACK: &str = if cfg!(target_arch = "wasm32") {
    "give one its image again with layout.update and \"image\""
} else {
    "read one from its file again with layout.update and \"path\" (in the app, Choose File… in the Format pane)"
};

/// How a notice says to give a north arrow an SVG again, or take it away.
const WAY_BACK_SVG: &str = if cfg!(target_arch = "wasm32") {
    "give one an SVG again with layout.update and \"svg\", or take it away with \"svg\": null (unlock the arrow first if it is locked)"
} else {
    "give one an SVG again with layout.update and \"svg\" or \"path\", or take it away with \"svg\": null (unlock the arrow first if it is locked)"
};

/// What is said of `gaps`: one notice for each [`PictureLoss`] among them, in its order, with the
/// pictures counted and the first ten named, each with its layout's name and its file's name
/// when it has them. Each is a loss, coded [`LossCode::DroppedPicture`] or, for a north arrow's
/// SVG, [`LossCode::DroppedNorthSvg`].
pub fn pictures_notices(gaps: &[PictureGap]) -> Vec<Note> {
    [PictureLoss::NoImage, PictureLoss::Undrawable, PictureLoss::NorthSvg]
        .into_iter()
        .filter_map(|why| {
            let these: Vec<&PictureGap> = gaps.iter().filter(|g| g.why == why).collect();
            if these.is_empty() {
                return None;
            }
            let named = these.iter().take(NAMED).map(|g| {
                let name = match &g.layout {
                    Some(layout) => format!("{} in layout '{}'", notice_cut(&g.name), notice_cut(layout)),
                    None => notice_cut(&g.name),
                };
                match (&g.file, &g.reason) {
                    (_, Some(reason)) => format!("{name} ({}, its image {reason})", g.id),
                    (Some(file), None) => format!("{name} ({}, {})", g.id, notice_cut(file)),
                    (None, None) => format!("{name} ({})", g.id),
                }
            });
            let mut named = named.collect::<Vec<_>>().join("; ");
            if these.len() > NAMED {
                named.push_str(&format!("; and {} more", these.len() - NAMED));
            }
            let n = these.len();
            let (what, way) = match why {
                PictureLoss::NoImage => (format!("{n} layout picture(s) have no image and are drawn as a grey box"), WAY_BACK),
                PictureLoss::Undrawable => (
                    format!(
                        "{n} layout picture(s) have an image that can't be drawn (damaged, or too large: over {PICTURE_MAX_DECLARED} \
                         pixels a side or over {PICTURE_MAX_DECODED_MB} MB once decoded) and are drawn as a grey box"
                    ),
                    WAY_BACK,
                ),
                PictureLoss::NorthSvg => {
                    (format!("{n} north arrow(s) have an SVG that can't be drawn and are drawn as the built-in arrow"), WAY_BACK_SVG)
                }
            };
            let code = if why == PictureLoss::NorthSvg { LossCode::DroppedNorthSvg } else { LossCode::DroppedPicture };
            Some(Note::loss(code, format!("{what}: {named}; {way}")))
        })
        .collect()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn said_text(gaps: &[PictureGap]) -> Vec<String> {
        pictures_notices(gaps).into_iter().map(|n| n.text).collect()
    }

    /// A 100 x 80 mm page with one picture, of `image` and from file `source`, in (10, 10, 60, 20).
    fn one_picture_page(image: &str, source: Option<&str>) -> Layout {
        let mut l = Layout::new("Pictures", 100.0, 80.0);
        l.add("Picture", (10.0, 10.0, 60.0, 20.0), ElementKind::picture(image.to_string(), source.map(String::from)));
        l
    }

    /// A picture without an image draws its grey box with its file's name in it; without a file,
    /// the word Picture, as before.
    #[test]
    fn a_picture_without_an_image_is_labelled_with_its_file_name() {
        assert_eq!(picture_label(None), None);
        assert_eq!(picture_label(Some("")), None);
        assert_eq!(picture_label(Some("/data/logos/north.png")), Some("north.png"));
        assert_eq!(picture_label(Some(r"\\server\share\logo.jpg")), Some("logo.jpg"));
        assert_eq!(picture_label(Some("https://example.invalid/north.png")), None);
        // Drawn: a named box differs from the plain one, and from one named otherwise.
        let page = |source: Option<&str>| one_picture_page("", source);
        let draw = |l: Layout| render(&l, &mut Vec::new(), 96.0, &PageInfo::default()).unwrap();
        let (plain, north, south) =
            (draw(page(None)), draw(page(Some("/data/logos/north.png"))), draw(page(Some("/data/logos/south.png"))));
        assert_ne!(plain.data(), north.data());
        assert_ne!(north.data(), south.data());
        // A source the rule doesn't keep draws as none.
        assert_eq!(draw(page(Some("https://example.invalid/north.png"))).data(), plain.data());
        // A file named Picture is fitted to its box as any name is: in a box too narrow for the
        // word, it is cut, where a picture with no file draws the word whole.
        let narrow = |source: Option<&str>| {
            let mut l = Layout::new("Pictures", 100.0, 80.0);
            let kind = ElementKind::picture(String::new(), source.map(String::from));
            l.add("Picture", (10.0, 10.0, 6.0, 4.0), kind);
            draw(l)
        };
        assert_eq!(picture_label(Some("/data/logos/Picture")), Some("Picture"));
        assert_ne!(narrow(Some("/data/logos/Picture")).data(), narrow(None).data());
    }

    /// Only the file's name reaches the page, the SVG and the PDF: two folders, the same drawing.
    #[test]
    fn the_grey_box_names_the_file_not_its_folders() {
        let (a, b) = (one_picture_page("", Some("/home/someone/logos/north.png")), one_picture_page("", Some(r"\\server\share\north.png")));
        let info = PageInfo::default();
        assert_eq!(render(&a, &mut Vec::new(), 96.0, &info).unwrap().data(), render(&b, &mut Vec::new(), 96.0, &info).unwrap().data());
        let svg = |l: &Layout| crate::svg::layout_svg(l, &mut Vec::new(), 72.0, &info).unwrap().0;
        let (sa, sb) = (svg(&a), svg(&b));
        assert_eq!(sa, sb);
        assert!(!sa.contains("someone") && !sa.contains("server"));
        let pdf = |l: &Layout| {
            let (drawing, _) = render_drawing(l, &mut Vec::new(), 150.0, &info).unwrap();
            crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "P")
        };
        assert_eq!(pdf(&a), pdf(&b));
    }

    /// A name too long for its box is cut to the box with "…"; one that fits is kept whole.
    #[test]
    fn a_long_file_name_is_cut_to_its_box() {
        let px = 13.3;
        let name = "a-very-long-picture-file-name-from-the-survey-office.png";
        let whole = crate::text::measure(name, px, false);
        assert_eq!(fitted_name(name, whole + 1.0, px), name);
        let cut = fitted_name(name, whole / 2.0, px);
        assert!(cut.ends_with('…') && name.starts_with(cut.trim_end_matches('…')), "{cut}");
        assert!(crate::text::measure(&cut, px, false) <= whole / 2.0, "{cut}");
        assert_eq!(fitted_name(name, 0.0, px), "…");
        assert_eq!(fitted_name(&"ü".repeat(300), 40.0, px).chars().last(), Some('…'));
    }

    /// The visible pictures drawn as a grey box, each with why and only its file's name; a
    /// picture that draws, or a hidden one, isn't listed.
    #[test]
    fn pictures_not_drawn_lists_each_picture_drawn_as_a_grey_box() {
        let huge = png_b64(30_000, 1, |_, _| [0x1F, 0x5C, 0x84]);
        let mut l = Layout::new("Pictures", 100.0, 80.0);
        let pictures: [(&str, Option<&str>); 6] = [
            (PIN_PNG, None),
            ("", Some("/data/logos/north.png")),
            ("", None),
            ("bm90IGFuIGltYWdl", None),
            (&huge, None),
            ("", Some("/data/logos/south.png")),
        ];
        for (image, source) in pictures {
            let kind = ElementKind::picture(image.to_string(), source.map(String::from));
            l.add("Picture", (10.0, 10.0, 40.0, 20.0), kind);
        }
        if let Some(e) = l.elements.last_mut() {
            e.visible = false;
        }
        assert_eq!(l.elements.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        let gaps = pictures_not_drawn(&l, &[]);
        let listed: Vec<(u32, PictureLoss, Option<String>)> = gaps.iter().map(|g| (g.id, g.why, g.file.clone())).collect();
        assert_eq!(
            listed,
            [
                (2, PictureLoss::NoImage, Some("north.png".to_string())),
                (3, PictureLoss::NoImage, None),
                (4, PictureLoss::Undrawable, None),
                (5, PictureLoss::Undrawable, None),
            ]
        );
        assert_eq!(gaps.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Picture 2", "Picture 3", "Picture 4", "Picture 5"]);
    }

    /// Only a picture whose box has some of the page under it is listed: one partly on the page
    /// draws part of its grey box; one wholly off it, or only touching its edge, draws none.
    #[test]
    fn a_picture_off_the_page_is_not_listed() {
        // Each box, whether it is listed, and whether it is far enough from the page's edge for
        // the page to show its grey box just when it is listed (the box's outline is drawn
        // across its edge, so half of it reaches the page from a box only touching it).
        let boxes: [((f64, f64, f64, f64), bool, bool); 15] = [
            ((10.0, 10.0, 20.0, 10.0), true, true),
            ((90.0, 10.0, 20.0, 10.0), true, true),
            ((-10.0, -5.0, 20.0, 10.0), true, true),
            ((10.0, 75.0, 20.0, 10.0), true, true),
            ((100.0, 10.0, 20.0, 10.0), false, false),
            ((-20.0, 10.0, 20.0, 10.0), false, false),
            ((10.0, 80.0, 20.0, 10.0), false, false),
            ((10.0, -10.0, 20.0, 10.0), false, false),
            ((110.0, 10.0, 20.0, 10.0), false, true),
            ((-40.0, 10.0, 20.0, 10.0), false, true),
            ((10.0, 90.0, 20.0, 10.0), false, true),
            ((10.0, -30.0, 20.0, 10.0), false, true),
            // Sizes only a hand-edited file has, before `Layout::clamp`: none, or turned back.
            ((10.0, 10.0, 0.0, 0.0), true, false),
            ((10.0, 10.0, -5.0, 10.0), true, false),
            ((10.0, 10.0, f64::NAN, 10.0), false, false),
        ];
        let page = |at: (f64, f64, f64, f64)| {
            let mut l = Layout::new("Pictures", 100.0, 80.0);
            l.add("Picture", (10.0, 10.0, 20.0, 10.0), ElementKind::picture(String::new(), None));
            if let Some(e) = l.elements.first_mut() {
                (e.x, e.y, e.w, e.h) = at;
            }
            l
        };
        let draw = |l: &Layout| render(l, &mut Vec::new(), 96.0, &PageInfo::default()).unwrap();
        let blank = draw(&Layout::new("Pictures", 100.0, 80.0));
        for (at, listed, clear) in boxes {
            let l = page(at);
            assert_eq!(pictures_not_drawn(&l, &[]).len(), usize::from(listed), "{at:?}");
            if clear {
                assert_eq!(draw(&l).data() != blank.data(), listed, "{at:?}");
            }
        }
        // `Layout::clamp`, which every layout read or edited goes through, gives a box a size.
        let mut l = page((10.0, 10.0, f64::NAN, 10.0));
        l.clamp();
        assert_eq!(pictures_not_drawn(&l, &[]).len(), 1);
    }

    /// One notice per kind, counted, the first ten named with their file's name, never a folder.
    #[test]
    fn the_picture_notices_count_and_name_each_kind() {
        let mut gaps: Vec<PictureGap> = (1..=12)
            .map(|id| PictureGap {
                id,
                name: format!("Logo {id}"),
                layout: None,
                file: Some("north.png".to_string()),
                why: PictureLoss::NoImage,
                reason: None,
            })
            .collect();
        gaps.push(PictureGap { id: 13, name: "Inset".to_string(), layout: None, file: None, why: PictureLoss::Undrawable, reason: None });
        let said = said_text(&gaps);
        assert_eq!(said.len(), 2, "{said:?}");
        let head = "12 layout picture(s) have no image and are drawn as a grey box: Logo 1 (1, north.png); ";
        assert!(said[0].starts_with(head), "{}", said[0]);
        assert!(said[0].contains("Logo 10 (10, north.png); and 2 more; read one"), "{}", said[0]);
        assert!(!said[0].contains("Logo 11"), "{}", said[0]);
        assert!(said[0].contains("; and 2 more; read one from its file again with layout.update and \"path\""), "{}", said[0]);
        let undrawable = "1 layout picture(s) have an image that can't be drawn (damaged, or too large: over 20000 pixels a side or over 512 MB once decoded)";
        assert!(said[1].starts_with(undrawable), "{}", said[1]);
        assert!(said[1].contains("drawn as a grey box: Inset (13); read one"), "{}", said[1]);
        let codes: Vec<_> = pictures_notices(&gaps).iter().map(|n| n.loss).collect();
        assert_eq!(codes, [Some(LossCode::DroppedPicture), Some(LossCode::DroppedPicture)]);
        assert!(said_text(&[]).is_empty());
    }

    /// A north arrow whose saved SVG doesn't draw is listed, and said to be drawn as the built-in
    /// arrow; one that draws, one with none, and a hidden one are not.
    #[test]
    fn a_north_arrow_whose_svg_cant_be_drawn_is_listed() {
        let good = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M5 0 L10 5 L0 5 Z"/></svg>"#;
        let mut l = Layout::new("Arrows", 100.0, 80.0);
        let filtered = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><filter id="f"><feGaussianBlur stdDeviation="3"/></filter><rect width="10" height="10" filter="url(#f)"/></svg>"#;
        let arrows: [Option<&str>; 5] = [None, Some(good), Some("not an image"), Some(filtered), Some("again not svg")];
        for svg in arrows {
            let mut kind = ElementKind::north_arrow(1);
            if let ElementKind::NorthArrow { svg: slot, .. } = &mut kind {
                *slot = svg.map(|t| t.into());
            }
            l.add("North Arrow", (10.0, 10.0, 20.0, 20.0), kind);
        }
        if let Some(e) = l.elements.last_mut() {
            e.visible = false;
        }
        let gaps = pictures_not_drawn(&l, &[]);
        let listed: Vec<(u32, PictureLoss)> = gaps.iter().map(|g| (g.id, g.why)).collect();
        assert_eq!(listed, [(3, PictureLoss::NorthSvg), (4, PictureLoss::NorthSvg)]);
        let said = said_text(&gaps);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("2 north arrow(s) have an SVG that can't be drawn"), "{}", said[0]);
        // Each arrow says why its own SVG isn't drawn, not one reason for all.
        assert!(
            said[0].contains("are drawn as the built-in arrow: North Arrow 3 (3, its image isn't an SVG RustGIS reads); "),
            "{}",
            said[0]
        );
        assert!(said[0].contains("North Arrow 4 (4, its image is an SVG with filters, text, images,"), "{}", said[0]);
        assert!(said[0].contains("layout.update and \"svg\""), "{}", said[0]);
        assert_eq!(pictures_notices(&gaps)[0].loss, Some(LossCode::DroppedNorthSvg));
        // Clean side: nothing is said when every SVG draws or none is set.
        l.elements.retain(|e| e.id <= 2);
        assert!(said_text(&pictures_not_drawn(&l, &[])).is_empty());
    }

    /// A long name is cut to 100 characters and "…"; in a report, the name and its layout's are
    /// each cut, so the layout is still named.
    #[test]
    fn a_long_picture_name_is_cut_and_keeps_its_layout() {
        let long = "n".repeat(150);
        let gap = |layout: Option<&str>| PictureGap {
            id: 4,
            name: long.clone(),
            layout: layout.map(String::from),
            file: Some("north.png".to_string()),
            why: PictureLoss::NoImage,
            reason: None,
        };
        let alone = said_text(&[gap(None)]);
        let cut = format!(": {}… (4, north.png);", "n".repeat(100));
        assert!(alone[0].contains(&cut), "{}", alone[0]);
        let in_report = said_text(&[gap(Some("L"))]);
        assert!(in_report[0].contains(&format!("{}… in layout 'L' (4, north.png);", "n".repeat(100))), "{}", in_report[0]);
        let long_layout = said_text(&[PictureGap { layout: Some("l".repeat(150)), ..gap(None) }]);
        assert!(long_layout[0].contains(&format!(" in layout '{}…' (4, north.png);", "l".repeat(100))), "{}", long_layout[0]);
    }

    /// A picture is decoded once while it is unchanged, however often its page is drawn and
    /// checked.
    #[test]
    fn a_layout_picture_is_decoded_once_while_it_is_unchanged() {
        // Colours no other test draws, so no other picture is this one.
        let first = png_b64(23, 17, |x, y| [0x3A, (x * 7) as u8, (y * 11) as u8]);
        let mut l = one_picture_page(&first, None);
        let info = PageInfo::default();
        let before = crate::picture::decodes();
        for _ in 0..3 {
            render(&l, &mut Vec::new(), 96.0, &info).unwrap();
        }
        assert!(pictures_not_drawn(&l, &[]).is_empty());
        assert!(pictures_not_drawn(&l, &[]).is_empty());
        assert!(picture_draws(&first));
        assert_eq!(crate::picture::decodes() - before, 1);
        // The image changed to another PNG: one more.
        let second = png_b64(23, 17, |x, y| [0x3B, (y * 5) as u8, (x * 9) as u8]);
        if let Some(e) = l.elements.first_mut() {
            e.kind = ElementKind::picture(second, None);
        }
        render(&l, &mut Vec::new(), 96.0, &info).unwrap();
        assert!(pictures_not_drawn(&l, &[]).is_empty());
        assert_eq!(crate::picture::decodes() - before, 2);
    }
}
