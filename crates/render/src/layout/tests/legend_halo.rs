//! A halo behind a layout legend's texts (#3722).

use super::*;
use rustgis_map::layout::TextHalo;

const MAGENTA: Rgba = Rgba::rgb(255, 0, 255);
const GREEN: Rgba = Rgba::rgb(0, 255, 0);

fn magenta_halo(width: f64) -> TextHalo {
    TextHalo { on: true, color: Some(MAGENTA), width, damaged: false }
}

/// The legend of `map` titled `title` over `subtitle` in `ink` on a 300-point square of `paper`,
/// a pixel a point, in `columns`.
fn drawn(map: &Map, (title, subtitle): (&str, &str), columns: usize, (ink, paper): (Rgba, Rgba), opts: LegendOptions) -> Pixmap {
    let mut pm = Pixmap::new(300, 300).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(paper.r(), paper.g(), paper.b(), 255));
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(20.0, 20.0, 260.0, 260.0).unwrap();
        legend_missing(c, r, map, ((title, subtitle), columns, LegendFit::Manual), None, opts, ink, 1.0);
    });
    pm
}

fn is_magenta(p: &tiny_skia::PremultipliedColorU8) -> bool {
    p.red() > 200 && p.green() < 60 && p.blue() > 200
}

/// The bounds (left, top, right, bottom) of the pixels `of` picks.
fn bounds(pm: &Pixmap, of: impl Fn(&tiny_skia::PremultipliedColorU8) -> bool) -> [u32; 4] {
    let mut found: Option<[u32; 4]> = None;
    for (i, p) in pm.pixels().iter().enumerate() {
        if of(p) {
            let (x, y) = (i as u32 % pm.width(), i as u32 / pm.width());
            let [a, b, c, d] = found.unwrap_or([x, y, x, y]);
            found = Some([a.min(x), b.min(y), c.max(x), d.max(y)]);
        }
    }
    found.expect("some pixel")
}

#[test]
fn a_legends_halo_shows_only_when_on() {
    let map = classes_map(3);
    let paper = (INK, Rgba::rgb(255, 255, 255));
    let plain = drawn(&map, ("Key", "Sub"), 1, paper, opts(true));
    let off = TextHalo { on: false, ..magenta_halo(4.0) };
    assert!(drawn(&map, ("Key", "Sub"), 1, paper, LegendOptions { halo: off, ..opts(true) }).data() == plain.data());
    let on = drawn(&map, ("Key", "Sub"), 1, paper, LegendOptions { halo: magenta_halo(4.0), ..opts(true) });
    // The title, the subtitle, the layer's name and each of its three labels.
    let title = LEGEND_ROW * LEGEND_TITLE_ROWS;
    for k in 0..6 {
        let top = if k == 0 { 20.0 } else { 20.0 + title + LEGEND_ROW * (k - 1) as f32 };
        let middle = (top + LEGEND_ROW / 2.0) as u32;
        assert!((0..300).any(|x| on.pixel(x, middle).is_some_and(|p| is_magenta(&p))), "line {k}");
    }
}

/// With no colour of its own, the halo of each level stands out from that level's text.
#[test]
fn an_automatic_halo_stands_out_from_each_levels_colour() {
    use rustgis_map::layout::{LegendLevel, LegendStyles};
    let map = classes_map(3);
    let level = |c| LegendLevel { color: Some(c), ..Default::default() };
    let styles = LegendStyles { title: level(Rgba::rgb(0, 0, 0)), label: level(Rgba::rgb(255, 255, 255)), ..Default::default() };
    let halo = TextHalo { on: true, color: None, width: 4.0, damaged: false };
    let pm = drawn(&map, ("Key", ""), 1, (INK, Rgba::rgb(128, 128, 128)), LegendOptions { halo, styles, ..opts(true) });
    let title = LEGEND_ROW * LEGEND_TITLE_ROWS;
    let any = |ys: std::ops::Range<f32>, left: u32, of: &dyn Fn(u8) -> bool| {
        (ys.start as u32..ys.end as u32).any(|y| (left..300).any(|x| pm.pixel(x, y).is_some_and(|p| of(p.green()))))
    };
    assert!(any(20.0..20.0 + title, 0, &|g| g > 220), "white round the black title");
    // Right of the swatches, below the layer's name.
    let labels = 20.0 + title + LEGEND_ROW + 3.0..20.0 + title + 4.0 * LEGEND_ROW;
    assert!(any(labels, 48, &|g| g < 60), "dark round the white labels");
}

/// Every halo is drawn before anything else in the legend, so a wide one covers no text of
/// another row or column and no swatch.
#[test]
fn a_legends_wide_halo_covers_no_text_or_swatch() {
    let map = classes_map(6);
    let paper = (GREEN, Rgba::rgb(255, 255, 255));
    for columns in [1, 2] {
        let plain = drawn(&map, ("Egjpy", "Egjpy"), columns, paper, opts(true));
        let haloed = drawn(&map, ("Egjpy", "Egjpy"), columns, paper, LegendOptions { halo: magenta_halo(10.0), ..opts(true) });
        // Solid ink and solid swatches: the palette's entry `v` is (v, 255 - v, 128).
        let solid = |p: &tiny_skia::PremultipliedColorU8| {
            (p.red() == 0 && p.green() == 255 && p.blue() == 0)
                || (p.blue() == 128 && (1..=6).contains(&p.red()) && p.green() == 255 - p.red())
        };
        assert!(plain.pixels().iter().filter(|p| solid(p)).count() > 100);
        for (before, after) in plain.pixels().iter().zip(haloed.pixels()) {
            assert!(!solid(before) || before == after, "{columns}: {before:?} became {after:?}");
        }
    }
}

/// The halo reaches the same way round the letters of the sans a legend draws by default as of a
/// face of its own.
#[test]
fn a_legends_halo_surrounds_its_letters_evenly() {
    let map = Map::new("m");
    let serif = text::Face { serif: true, ..Default::default() };
    let mut faces = vec![text::Face::default()];
    if crate::fonts::serif_available() {
        faces.push(serif);
    }
    for face in faces {
        let paper = (Rgba::rgb(0, 0, 220), Rgba::rgb(255, 255, 255));
        let text_size = 3.0 * rustgis_map::layout::LEGEND_TEXT_PT;
        let base = || LegendOptions { face, size: 3.0, text_size, ..opts(true) };
        let plain = drawn(&map, ("EHEH", ""), 1, paper, base());
        let haloed = drawn(&map, ("EHEH", ""), 1, paper, LegendOptions { halo: magenta_halo(4.0), ..base() });
        let ink = bounds(&plain, |p| p.red() < 128);
        let halo = bounds(&haloed, is_magenta);
        let reach = [ink[0] - halo[0], ink[1] - halo[1], halo[2] - ink[2], halo[3] - ink[3]];
        assert!(reach.iter().all(|r| (3..=8).contains(r)), "{face:?}: {reach:?}");
        assert!(reach[0].abs_diff(reach[2]) <= 2 && reach[1].abs_diff(reach[3]) <= 2, "{face:?}: {reach:?}");
    }
}

/// A WMS or WMTS legend picture takes no halo, and the rows after it stay where they were.
#[test]
fn a_legend_picture_takes_no_halo() {
    let map = Map::new("m");
    let mut picture = Pixmap::new(40, 30).unwrap();
    picture.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 255));
    let rows = vec![
        LegendRow::Head("Over".into(), None),
        LegendRow::Picture(std::sync::Arc::new(rustgis_tiles::cache::Payload::Image(picture)), "Over"),
        LegendRow::Head("Under".into(), None),
    ];
    let draw = |halo: TextHalo| {
        let opts = LegendOptions { halo, ..opts(true) };
        let mut pm = Pixmap::new(200, 100).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        let sides = symbol_sides(&rows, opts.scale);
        let sizes = RowSizes::of(&rows, &sides, opts.size, opts.look());
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 200.0, 100.0).unwrap();
            let (m, mut none) = (Measured::new(&rows, &sides, &sizes), Default::default());
            legend_column(c, r, m, (false, 0.0), &map, &opts, GREEN, 1.0, (Pass::Halos, &mut none));
            legend_column(c, r, m, (false, 0.0), &map, &opts, GREEN, 1.0, (Pass::Ink, &mut none));
        });
        pm
    };
    let (plain, haloed) = (draw(TextHalo::default()), draw(magenta_halo(2.0)));
    let black = |p: &tiny_skia::PremultipliedColorU8| p.red() == 0 && p.green() == 0 && p.blue() == 0;
    assert_eq!(bounds(&haloed, black), bounds(&plain, black));
    let green = |p: &tiny_skia::PremultipliedColorU8| p.red() == 0 && p.green() == 255 && p.blue() == 0;
    assert_eq!(bounds(&haloed, green), bounds(&plain, green));
}

/// A halo changes no measurement: a fit picks the same columns and text size with it.
#[test]
fn a_legends_halo_changes_no_fit() {
    let map = classes_map(30);
    let fit = |halo| {
        let mut pm = Pixmap::new(200, 120).unwrap();
        let mut fitted = None;
        crate::canvas::with_canvas(&mut pm, |c| {
            let r = Rect::from_xywh(0.0, 0.0, 200.0, 120.0).unwrap();
            let opts = LegendOptions { halo, ..opts(true) };
            fitted = legend_missing(c, r, &map, (("Key", ""), 1, LegendFit::AdjustColumnsAndSize), None, opts, INK, 1.0).1;
        });
        let f = fitted.expect("a fit");
        (f.columns, f.text_size, f.size)
    };
    assert_eq!(fit(magenta_halo(10.0)), fit(TextHalo::default()));
}

/// A vector export keeps each text's halo as a copy of its glyphs, every one before any text.
#[test]
fn a_legends_halos_are_recorded_before_its_texts() {
    let map = classes_map(3);
    let mut c = crate::canvas::Canvas::recording(300, 300).unwrap();
    let r = Rect::from_xywh(0.0, 0.0, 300.0, 300.0).unwrap();
    let opts = LegendOptions { halo: magenta_halo(4.0), ..opts(true) };
    legend_missing(&mut c, r, &map, (("Key", "Sub"), 1, LegendFit::Manual), None, opts, INK, 1.0);
    fn runs<'a>(items: &'a [crate::vector::Item], out: &mut Vec<&'a crate::vector::GlyphRun>) {
        for i in items {
            match i {
                crate::vector::Item::Glyphs(g) => out.push(g),
                crate::vector::Item::Group(g) => runs(&g.items, out),
                _ => {}
            }
        }
    }
    let (_, _, items) = c.into_drawing().unwrap().finish();
    let mut found = Vec::new();
    runs(&items, &mut found);
    let halos: Vec<bool> = found.iter().map(|g| g.halo.is_some()).collect();
    let n = halos.len() / 2;
    assert!(n >= 6 && halos.len() == 2 * n, "{halos:?}");
    assert!(halos[..n].iter().all(|h| *h) && halos[n..].iter().all(|h| !h), "{halos:?}");
}
