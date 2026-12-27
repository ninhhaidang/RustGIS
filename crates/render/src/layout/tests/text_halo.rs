//! A halo behind a layout text's letters (#3690).

use super::*;
use rustgis_map::layout::TextHalo;

const MAGENTA: Rgba = Rgba::rgb(255, 0, 255);

/// A 100 × 60 mm black page with black text `s` in a box at `at`, with a wide magenta halo when
/// `on`, changed by `f`.
fn page(s: &str, at: (f64, f64, f64, f64), on: bool, f: impl Fn(&mut ElementKind)) -> Layout {
    let mut l = Layout::new("Halo", 100.0, 60.0);
    l.paper = Some(Rgba::rgb(0, 0, 0));
    let mut kind = ElementKind::text(s, 20.0, Rgba::rgb(0, 0, 0), true);
    if let ElementKind::Text { halo, .. } = &mut kind {
        *halo = TextHalo { on, color: Some(MAGENTA), width: 4.0, damaged: false };
    }
    f(&mut kind);
    l.add("Note", at, kind);
    l
}

/// Where the halo's colour is on the page: its pixels' bounds (left, top, right, bottom) and count.
fn halo_at(l: &Layout) -> Option<([u32; 4], usize)> {
    let pm = render(l, &mut [], 72.0, &PageInfo::default()).unwrap();
    let mut found: Option<([u32; 4], usize)> = None;
    for (i, p) in pm.pixels().iter().enumerate() {
        if p.red() > 200 && p.green() < 60 && p.blue() > 200 {
            let (x, y) = (i as u32 % pm.width(), i as u32 / pm.width());
            let ([a, b, c, d], n) = found.unwrap_or(([x, y, x, y], 0));
            found = Some(([a.min(x), b.min(y), c.max(x), d.max(y)], n + 1));
        }
    }
    found
}

#[test]
fn a_texts_halo_shows_round_its_letters_only_when_on() {
    let at = (10.0, 10.0, 80.0, 40.0);
    assert_eq!(halo_at(&page("HOLE", at, false, |_| {})), None);
    assert!(halo_at(&page("HOLE", at, true, |_| {})).unwrap().1 > 100);
}

/// Every line's halo is drawn before any line's text, so none covers the line above it: the halo
/// takes no pixel that two lines set close inked solid.
#[test]
fn a_texts_halo_covers_no_line_of_it() {
    let close = |k: &mut ElementKind| {
        if let ElementKind::Text { line_spacing, color, .. } = k {
            (*line_spacing, *color) = (0.7, Rgba::rgb(0, 255, 0));
        }
    };
    let at = (10.0, 5.0, 80.0, 50.0);
    let draw = |on| render(&page("jgyp\nEEEE", at, on, close), &mut [], 72.0, &PageInfo::default()).unwrap();
    let green = |p: &tiny_skia::PremultipliedColorU8| p.green() == 255 && p.red() == 0 && p.blue() == 0;
    let (plain, haloed) = (draw(false), draw(true));
    assert!(plain.pixels().iter().filter(|p| green(p)).count() > 100);
    for (before, after) in plain.pixels().iter().zip(haloed.pixels()) {
        assert!(!green(before) || green(after), "{before:?} became {after:?}");
    }
}

/// The halo follows the letters as set: spaced out, aligned, and turned with the text.
#[test]
fn a_texts_halo_follows_its_spacing_alignment_and_turn() {
    let at = (10.0, 5.0, 80.0, 50.0);
    let set = |align: TextAlign, spacing: f64, turn: f64| {
        move |k: &mut ElementKind| {
            if let ElementKind::Text { align: a, letter_spacing, rotation, .. } = k {
                (*a, *letter_spacing, *rotation) = (align, spacing, turn);
            }
        }
    };
    let bounds = |align, spacing, turn| halo_at(&page("IIII", at, true, set(align, spacing, turn))).unwrap().0;
    let [l, _, r, _] = bounds(TextAlign::Left, 0.0, 0.0);
    let [sl, _, sr, _] = bounds(TextAlign::Left, 12.0, 0.0);
    // Three gaps of 12 points, a pixel a point at 72 dpi.
    let wider = (sr - sl) as i32 - (r - l) as i32;
    assert!((34..=38).contains(&wider), "{wider}");
    let [cl, ..] = bounds(TextAlign::Center, 0.0, 0.0);
    let [rl, _, rr, _] = bounds(TextAlign::Right, 0.0, 0.0);
    assert!(l < cl && cl < rl, "{l} {cl} {rl}");
    // The box ends 90 mm across the page.
    assert!((rr as f64 - 90.0 * 72.0 / 25.4).abs() < 12.0, "{rr}");
    // A square box, so the turned text stays on the page.
    let square = (30.0, 10.0, 40.0, 40.0);
    let turned = |turn| halo_at(&page("IIII", square, true, set(TextAlign::Left, 0.0, turn))).unwrap();
    let ([ul, ut, ur, ub], _) = turned(0.0);
    let ([tl, tt, tr, tb], _) = turned(90.0);
    assert!(((tb - tt) as i32 - (ur - ul) as i32).abs() <= 2 && ((tr - tl) as i32 - (ub - ut) as i32).abs() <= 2, "{tl} {tt} {tr} {tb}");
    assert!(turned(33.0).1 > 100);
}

/// A line past the box is not drawn, and neither is its halo.
#[test]
fn a_texts_halo_leaves_out_the_lines_the_box_does() {
    let at = (10.0, 5.0, 80.0, 8.0);
    // The box draws its first line and the one just past it; the rest add nothing.
    let two = halo_at(&page("HH\nHH", at, true, |_| {})).unwrap();
    let many = halo_at(&page("HH\nHH\nHH\nHH\nHH\nHH", at, true, |_| {})).unwrap();
    assert_eq!(many, two);
}

/// A vector export keeps the halo as copies of the glyphs, one a line, before the text's runs.
#[test]
fn a_texts_halo_is_recorded_as_copies_of_its_glyphs() {
    let mut l = page("AB\nCD", (10.0, 5.0, 80.0, 50.0), true, |_| {});
    l.paper = None;
    let id = l.elements[0].id;
    let env = Default::default();
    let (drawing, ..) = record_element(&l, id, &mut [], 72.0, (&PageInfo::default(), &env), &mut Vec::new(), &mut None).unwrap().unwrap();
    fn runs<'a>(items: &'a [crate::vector::Item], out: &mut Vec<&'a crate::vector::GlyphRun>) {
        for i in items {
            match i {
                crate::vector::Item::Glyphs(g) => out.push(g),
                crate::vector::Item::Group(g) => runs(&g.items, out),
                _ => {}
            }
        }
    }
    let (_, _, items) = drawing.finish();
    let mut found = Vec::new();
    runs(&items, &mut found);
    let kinds: Vec<bool> = found.iter().map(|g| g.halo.is_some()).collect();
    assert_eq!(kinds, [true, true, false, false]);
}

/// A wide halo on small text reaches past the room a turned text is drawn in unless it is made
/// for it: turned a quarter, it keeps the size it has upright. Also runs in a child process with
/// the built-in light font (`RUSTGIS_BUILTIN_FONTS=1`), whose 4 pt stems stay below half coverage
/// on every platform (#3711).
#[test]
fn a_turned_texts_wide_halo_is_not_cut() {
    let small = |turn: f64| {
        move |k: &mut ElementKind| {
            if let ElementKind::Text { size, rotation, halo, .. } = k {
                (*size, *rotation, halo.width) = (4.0, turn, 10.0);
            }
        }
    };
    let at = (30.0, 20.0, 30.0, 20.0);
    let [l, t, r, b] = halo_at(&page("III", at, true, small(0.0))).unwrap().0;
    let [tl, tt, tr, tb] = halo_at(&page("III", at, true, small(90.0))).unwrap().0;
    assert!(((tb - tt) as i32 - (r - l) as i32).abs() <= 2 && ((tr - tl) as i32 - (b - t) as i32).abs() <= 2);
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::var_os("RUSTGIS_HALO_BUILTIN_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "layout::tests::text_halo::a_turned_texts_wide_halo_is_not_cut", "--nocapture"])
            .env("RUSTGIS_HALO_BUILTIN_CHILD", "1")
            .env("RUSTGIS_BUILTIN_FONTS", "1")
            .output()
            .unwrap();
        // A stale path matches no test, and libtest exits 0 then: the child must have run this one.
        let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{stderr}");
    }
}

/// A see-through halo is one coat round the whole text: no darker between a justified line's words
/// or where one line's halo reaches the next (#5972).
#[test]
fn a_see_through_halo_is_one_coat_round_the_whole_text() {
    for (text, justified) in [("II\nII", false), ("I I I I I I I I I I I I I I I I I I I I I I I I", true), ("II II\nII II", false)] {
        let l = page(text, (5.0, 5.0, 90.0, 50.0), true, |k| {
            if let ElementKind::Text { halo, justify, wrap, line_spacing, .. } = k {
                (halo.color, halo.width, *line_spacing) = (Some(Rgba::new(255, 0, 255, 128)), 10.0, 0.8);
                if justified {
                    (*justify, *wrap) = (true, true);
                }
            }
        });
        let pm = render(&l, &mut [], 72.0, &PageInfo::default()).unwrap();
        let most = pm.pixels().iter().map(|p| p.red()).max().unwrap();
        // One coat of half magenta on black is 128; two are 192.
        assert!((120..=132).contains(&most), "{text:?}: {most}");
    }
}
