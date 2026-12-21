//! The soft shadows of pictures and texts (#3458): a picture casts along its opaque pixels, a
//! text the shadow of its background, and one without a background none.

use super::*;
use base64::Engine as _;
use rustgis_map::layout::{Background, PictureClip, Shadow};

/// 3 mm right and down, hard-edged, black at half.
const SHADOW: Shadow = Shadow { dx: 3.0, dy: 3.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 0.5 };

/// A 20 × 10 picture, its left half opaque black and its right half clear, as base64 PNG.
fn half_clear() -> String {
    let mut pm = Pixmap::new(20, 10).unwrap();
    pm.fill_rect(
        tiny_skia::Rect::from_xywh(0.0, 0.0, 10.0, 10.0).unwrap(),
        &crate::paint(Rgba::rgb(0, 0, 0), 1.0),
        Transform::identity(),
        None,
    );
    base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap())
}

/// A 100 × 50 mm page with `kind` in (10, 10) to (50, 30) mm, its background `background`, and
/// [`SHADOW`] when `shadow`.
fn page_with(kind: ElementKind, background: Option<Background>, shadow: bool) -> Layout {
    let mut l = Layout::new("L", 100.0, 50.0);
    let id = l.add("Element", (10.0, 10.0, 40.0, 20.0), kind);
    let e = l.element_mut(id).unwrap();
    e.background = background;
    e.shadow = shadow.then_some(SHADOW);
    l
}

fn png(l: &Layout) -> Pixmap {
    render(l, &mut [], 96.0, &PageInfo::default()).unwrap()
}

/// The grey at `(x, y)` mm.
fn grey(pm: &Pixmap, (x, y): (f64, f64)) -> u8 {
    rgb(pm, (x * 96.0 / 25.4).round() as u32, (y * 96.0 / 25.4).round() as u32).0
}

/// A picture casts the shadow of its opaque pixels only: beside and below its opaque half, none
/// beside its clear half, where its box's shadow would be (#3458).
#[test]
fn a_picture_casts_its_shadow_where_it_is_opaque() {
    let picture = || ElementKind::Picture { image: half_clear(), source: None, clip: PictureClip::Rectangle, radius: 0.0 };
    let (plain, cast) = (png(&page_with(picture(), None, false)), png(&page_with(picture(), None, true)));
    // The opaque half is (10, 10) to (30, 30) mm; its shadow (13, 13) to (33, 33).
    for at in [(31.5, 20.0), (20.0, 31.5)] {
        assert_eq!(grey(&plain, at), 255, "{at:?} on the plain page");
        let g = grey(&cast, at);
        assert!((100..200).contains(&g), "{at:?}: {g}");
    }
    // Under the clear half and below it: the page, which the box's shadow would have shaded.
    for at in [(40.0, 20.0), (40.0, 31.5), (51.5, 20.0)] {
        assert_eq!(grey(&cast, at), 255, "{at:?}");
    }
    // A picture not read draws its placeholder and casts nothing.
    let unread =
        || ElementKind::Picture { image: String::new(), source: Some("gone.png".into()), clip: PictureClip::Rectangle, radius: 0.0 };
    assert!(png(&page_with(unread(), None, true)).data() == png(&page_with(unread(), None, false)).data());
}

/// A text with a background casts the shadow of its background box, padding included; one without
/// a background casts none (#3458).
#[test]
fn a_text_casts_the_shadow_of_its_background() {
    let black = Rgba::rgb(0, 0, 0);
    let text = || ElementKind::text("Title", 12.0, black, false);
    let boxed = Some(Background { padding: 2.0, ..Background::filled(Rgba::rgb(0xFF, 0xFF, 0xFF)) });
    let (plain, cast) = (png(&page_with(text(), boxed, false)), png(&page_with(text(), boxed, true)));
    // Its background is (8, 8) to (52, 32) mm; its shadow (11, 11) to (55, 35).
    for at in [(53.5, 20.0), (30.0, 33.5)] {
        assert_eq!(grey(&plain, at), 255, "{at:?} on the plain page");
        let g = grey(&cast, at);
        assert!((100..200).contains(&g), "{at:?}: {g}");
    }
    assert_eq!(grey(&cast, (57.0, 20.0)), 255);
    // Without a background it casts nothing, even given one (a file the read hasn't repaired).
    assert!(png(&page_with(text(), None, true)).data() == png(&page_with(text(), None, false)).data());
}

/// In an SVG, a text's shadow is an `<image>` in its group before its background's `<rect>`, and a
/// picture's is an `<image>` before its own; none without a shadow (#3458).
#[test]
fn a_text_or_pictures_shadow_is_an_image_under_it_in_an_svg() {
    let svg = |l: &Layout| crate::svg::layout_svg(l, &mut [], 150.0, &PageInfo::default()).unwrap().0;
    let text = || ElementKind::text("Title", 12.0, Rgba::rgb(0, 0, 0), false);
    let boxed = Some(Background::filled(Rgba::rgb(0xFF, 0xFF, 0xFF)));
    let group = |s: &str| s[s.find("id=\"element-").unwrap()..].to_string();
    let plain = group(&svg(&page_with(text(), boxed, false)));
    assert!(!plain.contains("<image"), "{plain}");
    let cast = group(&svg(&page_with(text(), boxed, true)));
    let (image, rect) = (cast.find("<image"), cast.find("<rect"));
    assert!(image.zip(rect).is_some_and(|(i, r)| i < r), "the shadow first: {cast}");
    let picture = || ElementKind::Picture { image: half_clear(), source: None, clip: PictureClip::Rectangle, radius: 0.0 };
    let images = |shadow| group(&svg(&page_with(picture(), None, shadow))).matches("<image").count();
    assert_eq!((images(false), images(true)), (1, 2));
}

/// A picture cut to a circle (#5200) casts a round shadow, leaving the corners of its box clear on
/// the page, including when turned (#3458).
#[test]
fn a_cut_picture_casts_its_shadow_along_its_shape() {
    let mut pm = Pixmap::new(20, 20).unwrap();
    pm.fill(tiny_skia::Color::BLACK);
    let solid = base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap());
    let mut l = Layout::new("L", 100.0, 100.0);
    let id = l.add(
        "Photo",
        (10.0, 10.0, 40.0, 40.0),
        ElementKind::Picture { image: solid, source: None, clip: PictureClip::Circle, radius: 0.0 },
    );
    l.element_mut(id).unwrap().shadow = Some(SHADOW);
    let cast = png(&l);
    // The circle is 40 mm across about (30, 30); its shadow is about (33, 33), radius 20.
    for at in [(51.5, 33.0), (33.0, 51.5)] {
        let g = grey(&cast, at);
        assert!((100..200).contains(&g), "{at:?}: {g}");
    }
    // The bottom-right corner of its box's shadow at (51.5, 51.5) is ~26.2 mm from (33, 33) > 20.
    assert_eq!(grey(&cast, (51.5, 51.5)), 255);
    // Turned 45 degrees, the circle stays round and still casts the same round shadow.
    l.element_mut(id).unwrap().set_rotation(45.0);
    let turned = png(&l);
    for at in [(51.5, 33.0), (33.0, 51.5)] {
        let g = grey(&turned, at);
        assert!((100..200).contains(&g), "turned {at:?}: {g}");
    }
    assert_eq!(grey(&turned, (51.5, 51.5)), 255);
}

/// A hard shadow at no offset or blur, opaque black.
const HARD: Shadow = Shadow { dx: 0.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 };

/// A `w` × `h` opaque black picture as base64 PNG.
fn solid_png(w: u32, h: u32) -> String {
    let mut pm = Pixmap::new(w, h).unwrap();
    pm.fill(tiny_skia::Color::BLACK);
    base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap())
}

/// A sub-pixel picture casts the shadow of its drawn, unclamped box: 0.1 mm wide at 96 dpi is
/// 0.378 px, not the 1 px wide box a clamped shadow casts (#5277).
#[test]
fn a_subpixel_picture_casts_its_drawn_width() {
    let k = 96.0 / 25.4;
    let page = tiny_skia::IntRect::from_xywh(0, 0, (40.0 * k) as u32, (40.0 * k) as u32).unwrap();
    let cast_at = |clip| {
        let mut l = Layout::new("L", 40.0, 40.0);
        let id = l.add(
            "Thin",
            (10.0 / k, 10.0 / k, 0.1, 10.0),
            ElementKind::Picture { image: solid_png(1, 10), source: None, clip, radius: 0.0 },
        );
        l.element_mut(id).unwrap().shadow = Some(HARD);
        element_shadow((&l, &[]), l.element(id).unwrap(), k, (page, k))
    };
    // Cut to an ellipse, the 0.378 px wide shape antialiases to partial coverage.
    let cut = shadow_alpha(&cast_at(PictureClip::Ellipse), (10, 28));
    assert!((40..=100).contains(&cut), "sub-pixel cut picture shadow alpha: {cut}");
    // Uncut, the scaled image starts at page pixel 10 and is 0.378 px wide: it paints no pixel
    // centre there, so its shadow casts none, where a 1 px box casts an opaque pixel.
    let uncut = shadow_alpha(&cast_at(PictureClip::Rectangle), (10, 28));
    assert_eq!(uncut, 0, "sub-pixel uncut picture shadow alpha");
}

/// Above 300 dpi (`sk < k`), a sub-pixel shape or text background clamps its shadow's size to a
/// whole page pixel (`k`), not a whole shadow pixel (`sk`), as `draw_page` draws it (#5277).
#[test]
fn a_subpixel_shape_and_background_cast_a_page_pixel_above_300_dpi() {
    let k = 600.0 / 25.4;
    let sk = SHADOW_RECORDED_K;
    let page = tiny_skia::IntRect::from_xywh(0, 0, (40.0 * k) as u32, (30.0 * k) as u32).unwrap();
    let at_pixel = |kind: ElementKind, background: bool| {
        let mut l = Layout::new("L", 40.0, 30.0);
        let id = l.add("Thin", (10.0 / k, 10.0 / k, 0.02, 10.0), kind);
        let e = l.element_mut(id).unwrap();
        if background {
            e.background = Some(Background::filled(Rgba::rgb(0, 0, 0)));
        }
        e.shadow = Some(HARD);
        let cast = element_shadow((&l, &[]), l.element(id).unwrap(), sk, (page, k));
        // At 600 dpi the box starts at page pixel 10 and spans one page pixel, 0.5 sk pixels from
        // sk pixel 5: half coverage, where a whole sk pixel would be opaque.
        shadow_alpha(&cast, (5, 10))
    };
    let rectangle =
        ElementKind::Rectangle { fill: Rgba::rgb(0, 0, 0), outline: Rgba::new(0, 0, 0, 0), width: 0.0, radius: 0.0, dash: None };
    let shape = at_pixel(rectangle, false);
    let background = at_pixel(ElementKind::text("Thin", 12.0, Rgba::rgb(0, 0, 0), false), true);
    for (what, alpha) in [("rectangle", shape), ("text background", background)] {
        assert!((80..=180).contains(&alpha), "{what} shadow alpha: {alpha}");
    }
}
