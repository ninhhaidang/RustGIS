//! Layout pictures cut to a shape (#5200): on the page, alone, in a PDF and in an SVG.
#![cfg(not(target_arch = "wasm32"))]

use rustgis_map::layout::{Background, PictureClip};

use super::*;

/// The photo's one colour.
const PHOTO: [u8; 3] = [0x1F, 0x5C, 0x84];

/// A 100 × 80 mm page with a square 40 × 40 photo in (20, 20, 40, 40) mm, cut to `clip` with
/// corners of `radius` mm; its id is 1.
fn photo_page(clip: PictureClip, radius: f64) -> Layout {
    let mut l = Layout::new("Photos", 100.0, 80.0);
    let image = png_b64(40, 40, |_, _| PHOTO);
    l.add("Photo", (20.0, 20.0, 40.0, 40.0), ElementKind::Picture { image, source: None, clip, radius });
    l
}

/// The colour of `pm` at (`x`, `y`) millimetres, at `dpi`.
fn at(pm: &Pixmap, dpi: f64, (x, y): (f64, f64)) -> [u8; 4] {
    let k = dpi / 25.4;
    let p = pm.pixel((x * k) as u32, (y * k) as u32).unwrap().demultiply();
    [p.red(), p.green(), p.blue(), p.alpha()]
}

fn page(l: &Layout) -> Pixmap {
    render(l, &mut Vec::new(), 96.0, &PageInfo::default()).unwrap()
}

const WHITE: [u8; 4] = [255, 255, 255, 255];
const OPAQUE_PHOTO: [u8; 4] = [PHOTO[0], PHOTO[1], PHOTO[2], 255];

/// A square photo cut to a circle leaves the corners of its box to what is under it (the paper on
/// the page, nothing when it is drawn alone), and covers the circle; uncut, it covers its box.
#[test]
fn a_photo_cut_to_a_circle_leaves_its_corners_to_what_is_under_it() {
    let corner = (21.0, 21.0);
    let centre = (40.0, 40.0);
    let circle = page(&photo_page(PictureClip::Circle, 0.0));
    assert_eq!(at(&circle, 96.0, corner), WHITE);
    assert_eq!(at(&circle, 96.0, centre), OPAQUE_PHOTO);
    // Just inside the circle's edge, at its left, top, right and bottom.
    for p in [(20.6, 40.0), (40.0, 20.6), (59.4, 40.0), (40.0, 59.4)] {
        assert_eq!(at(&circle, 96.0, p), OPAQUE_PHOTO, "{p:?}");
    }
    let uncut = page(&photo_page(PictureClip::Rectangle, 0.0));
    assert_eq!(at(&uncut, 96.0, corner), OPAQUE_PHOTO);
    // Drawn alone (an SVG's picture of it), its corners are transparent.
    let l = photo_page(PictureClip::Circle, 0.0);
    let env = Env::default();
    let (alone, _) = render_element(&l, 1, &mut Vec::new(), 96.0, (&PageInfo::default(), &env), &mut None).unwrap().unwrap();
    let k = 96.0 / 25.4;
    assert_eq!(alone.pixel((1.0 * k) as u32, (1.0 * k) as u32).unwrap().alpha(), 0);
    assert_eq!(alone.pixel((20.0 * k) as u32, (20.0 * k) as u32).unwrap().alpha(), 255);
}

/// An ellipse fills a wide box and a rounded rectangle cuts only its corners; each is covered by
/// the image, centred and cut, never stretched: a 40 × 20 photo, its left half one colour and its
/// right half another, covers a 40 × 40 box with its middle half, the halves meeting in the middle.
#[test]
fn the_image_covers_each_shape_centred_and_cut() {
    let mut l = Layout::new("Photos", 100.0, 80.0);
    let (left, right) = ([200, 30, 30], [30, 200, 30]);
    let image = png_b64(40, 20, |x, _| if x < 20 { left } else { right });
    let wide = ElementKind::Picture { image: image.clone(), source: None, clip: PictureClip::Ellipse, radius: 0.0 };
    l.add("Wide", (5.0, 5.0, 60.0, 20.0), wide);
    l.add("Rounded", (5.0, 30.0, 40.0, 40.0), ElementKind::Picture { image, source: None, clip: PictureClip::Rounded, radius: 8.0 });
    let pm = page(&l);
    // The ellipse: its box's corners are paper; its ends, halfway down, are the image.
    assert_eq!(at(&pm, 96.0, (6.0, 6.0)), WHITE);
    assert_eq!(at(&pm, 96.0, (5.6, 15.0))[..3], left);
    assert_eq!(at(&pm, 96.0, (64.4, 15.0))[..3], right);
    // The rounded square: a corner is paper, a point past the rounding on the top edge is image.
    assert_eq!(at(&pm, 96.0, (5.6, 30.6)), WHITE);
    assert_eq!(at(&pm, 96.0, (15.0, 30.6))[..3], left);
    // Covered, not stretched: the photo, scaled to the box's height, shows its middle half, so its
    // halves meet in the middle; a point 5 mm either side of the middle is each half.
    assert_eq!(at(&pm, 96.0, (20.0, 50.0))[..3], left);
    assert_eq!(at(&pm, 96.0, (30.0, 50.0))[..3], right);
}

/// A PDF and an SVG cut the picture with a clip path around its own pixels: the PDF holds the
/// photo once, 40 × 40 as it is, with no soft mask (the cut isn't baked into a picture of it), and
/// a clip its page without one doesn't have; the SVG writes a clipPath.
#[test]
fn a_pdf_and_an_svg_cut_the_image_itself_with_a_clip_path() {
    let info = PageInfo::default();
    let pdf = |l: &Layout| {
        let (drawing, pictured) = render_drawing(l, &mut Vec::new(), 300.0, &info).unwrap();
        assert!(pictured.is_empty(), "{pictured:?}");
        crate::pdf::tests::objects(&crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "P"))
    };
    let clips = |objects: &[(String, Vec<u8>)]| {
        objects.iter().map(|(_, data)| String::from_utf8_lossy(data).matches("W n\n").count()).sum::<usize>()
    };
    let (cut, uncut) = (pdf(&photo_page(PictureClip::Circle, 0.0)), pdf(&photo_page(PictureClip::Rectangle, 0.0)));
    for objects in [&cut, &uncut] {
        let images: Vec<&String> = objects.iter().map(|(dict, _)| dict).filter(|d| d.contains("/Subtype /Image")).collect();
        assert_eq!(images.len(), 1, "{images:?}");
        assert!(images[0].contains("/Width 40 /Height 40") && !images[0].contains("/SMask"), "{}", images[0]);
    }
    assert!(clips(&cut) > clips(&uncut), "{} clips cut, {} uncut", clips(&cut), clips(&uncut));
    let svg = |l: &Layout| crate::svg::layout_svg(l, &mut Vec::new(), 300.0, &info).unwrap().0;
    let (cut, uncut) = (svg(&photo_page(PictureClip::Circle, 0.0)), svg(&photo_page(PictureClip::Rectangle, 0.0)));
    assert!(cut.contains("<clipPath") && cut.matches("<image").count() == 1, "{cut}");
    assert!(!uncut.contains("<clipPath"), "{uncut}");
}

/// A cut picture's background follows its shape, grown by its padding, its outline over the
/// image: on the page, a red ring round the circle, none at the box's corner; in the SVG, an
/// ellipse filled under the image and one outlined over it.
#[test]
fn a_cut_pictures_background_follows_its_shape() {
    let mut l = photo_page(PictureClip::Circle, 0.0);
    let red = Rgba::rgb(220, 0, 0);
    l.element_mut(1).unwrap().background =
        Some(Background { fill: Rgba::rgb(0, 0, 0), outline: red, width: 6.0, radius: 0.0, padding: 0.0 });
    let pm = page(&l);
    // The outline's middle lies along the circle's edge, over the image.
    assert_eq!(at(&pm, 96.0, (40.0, 20.2))[..3], [220, 0, 0]);
    assert_eq!(at(&pm, 96.0, (21.0, 21.0)), WHITE);
    let svg = crate::svg::layout_svg(&l, &mut Vec::new(), 96.0, &PageInfo::default()).unwrap().0;
    let fill = svg.find(r##"<ellipse cx="40" cy="40" rx="20" ry="20" fill="#000000" stroke="none"/>"##).unwrap();
    let ring = svg.find(r##"<ellipse cx="40" cy="40" rx="20" ry="20" fill="none" stroke="#dc0000""##).unwrap();
    let image = svg.find("<image").unwrap();
    assert!(fill < image && image < ring, "{svg}");
}

/// A picture without a clip saves as before and draws its image whole in its box, centred: a
/// 40 × 20 photo in a 40 × 40 box leaves the paper above and below it.
#[test]
fn a_picture_without_a_clip_draws_as_before() {
    let mut l = Layout::new("Photos", 100.0, 80.0);
    let image = png_b64(40, 20, |_, _| PHOTO);
    let kind: ElementKind = serde_json::from_value(serde_json::json!({"Picture": {"image": image}})).unwrap();
    assert_eq!(kind.picture_clip(), Some((PictureClip::Rectangle, 0.0)));
    assert_eq!(serde_json::to_value(&kind).unwrap(), serde_json::json!({"Picture": {"image": image}}));
    l.add("Photo", (20.0, 20.0, 40.0, 40.0), kind);
    let pm = page(&l);
    assert_eq!(at(&pm, 96.0, (21.0, 25.0)), WHITE);
    assert_eq!(at(&pm, 96.0, (21.0, 31.0)), OPAQUE_PHOTO);
    assert_eq!(at(&pm, 96.0, (59.0, 49.0)), OPAQUE_PHOTO);
    assert_eq!(at(&pm, 96.0, (59.0, 55.0)), WHITE);
}

/// The images and the notices of `l` exported to PDF at 300 dpi, with no picture made for it
/// larger than `limit` pixels.
fn pdf_under_limit(l: &Layout, limit: usize) -> (Vec<String>, Vec<String>) {
    let _limit = crate::canvas::SubLimit::set(limit);
    crate::approximations::take();
    let (drawing, _) = render_drawing(l, &mut Vec::new(), 300.0, &PageInfo::default()).unwrap();
    let said = crate::approximations::take().into_iter().map(|n| n.text).collect();
    let objects = crate::pdf::tests::objects(&crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "P"));
    let images = objects.into_iter().map(|(dict, _)| dict).filter(|d| d.contains("/Subtype /Image")).collect();
    (images, said)
}

/// A cut picture 5000 mm across, far larger than its page, is recorded in a PDF on a picture no
/// larger than the page's pixels (#5200 review): drawn, its image once as it is, and nothing said.
/// With no picture its size to be had, it isn't drawn, and that is said.
#[test]
fn a_huge_cut_picture_is_recorded_on_no_more_than_the_page() {
    let mut l = photo_page(PictureClip::Circle, 0.0);
    let e = l.element_mut(1).unwrap();
    (e.x, e.y, e.w, e.h) = (50.0 - 2500.0, 40.0 - 2500.0, 5000.0, 5000.0);
    let k: f64 = 300.0 / 25.4;
    let page_pixels = ((100.0 * k).ceil() * (80.0 * k).ceil()) as usize;
    let (images, said) = pdf_under_limit(&l, page_pixels);
    assert_eq!(images.len(), 1, "{images:?} {said:?}");
    assert!(images[0].contains("/Width 40 /Height 40"), "{}", images[0]);
    assert!(said.is_empty(), "{said:?}");
    let (images, said) = pdf_under_limit(&l, 1_000);
    assert!(images.is_empty(), "{images:?}");
    let left_out = r#"layout "Photos", Photo (1): its picture, cut to its shape, isn't drawn, as there isn't memory for it; a smaller export may draw it"#;
    assert_eq!(said, vec![left_out.to_string()]);
}

/// A cut picture's rounded background takes its own radius when that is larger than the clip's
/// grown by the padding (#5200 review): on the page, its corner is paper inside the smaller
/// rounding; in the SVG, its rectangle's corners are the larger.
#[test]
fn a_rounded_pictures_background_keeps_its_own_larger_radius() {
    let mut l = photo_page(PictureClip::Rounded, 2.0);
    l.element_mut(1).unwrap().background =
        Some(Background { fill: Rgba::rgb(0, 0, 0), outline: Rgba::rgb(0, 0, 0), width: 0.0, radius: 8.0, padding: 3.0 });
    let pm = page(&l);
    // The background's box is (17, 17, 46, 46): 4.5 mm from the centre of a 5 mm rounding, 8.8 mm
    // from that of an 8 mm one.
    assert_eq!(at(&pm, 96.0, (18.8, 18.8)), WHITE);
    assert_eq!(at(&pm, 96.0, (18.8, 40.0)), [0, 0, 0, 255]);
    let svg = crate::svg::layout_svg(&l, &mut Vec::new(), 96.0, &PageInfo::default()).unwrap().0;
    assert!(svg.contains(r##"<rect x="17" y="17" width="46" height="46" rx="8" fill="#000000" stroke="none"/>"##), "{svg}");
}

/// A cut picture with no image to draw has its grey box cut to its shape, as its image would be:
/// the corners of its box are paper, the circle grey.
#[test]
fn a_cut_picture_with_no_image_has_its_grey_box_cut_too() {
    let no_image = |clip| {
        let mut l = photo_page(clip, 0.0);
        if let Some(ElementKind::Picture { image, .. }) = l.element_mut(1).map(|e| &mut e.kind) {
            image.clear();
        }
        page(&l)
    };
    let cut = no_image(PictureClip::Circle);
    assert_eq!(at(&cut, 96.0, (21.0, 21.0)), WHITE);
    assert_eq!(at(&cut, 96.0, (59.0, 59.0)), WHITE);
    assert_ne!(at(&cut, 96.0, (40.0, 25.0)), WHITE);
    assert_ne!(at(&no_image(PictureClip::Rectangle), 96.0, (21.0, 21.0)), WHITE);
}
