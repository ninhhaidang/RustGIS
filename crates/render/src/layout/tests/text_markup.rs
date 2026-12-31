//! A layout text with its inline marks read (#5198): each part in its own look, on its line's
//! baseline, wrapped and spread by the widths the parts draw.

use super::*;

const DPI: f64 = 300.0;

/// A white page with `text` at 12 pt in black in (10, 10, 40, 60) mm, its marks read or not, `f`
/// changing the rest.
fn page(text: &str, marks: bool, f: impl FnOnce(&mut ElementKind)) -> Layout {
    let mut l = Layout::new("L", 100.0, 100.0);
    l.paper = Some(Rgba::rgb(255, 255, 255));
    let mut kind = ElementKind::text(text, 12.0, Rgba::rgb(0, 0, 0), false);
    if let ElementKind::Text { markup, .. } = &mut kind {
        *markup = marks;
    }
    f(&mut kind);
    l.add("Note", (10.0, 10.0, 40.0, 60.0), kind);
    l
}

fn drawn(l: &Layout) -> Pixmap {
    render(l, &mut [], DPI, &PageInfo::default()).unwrap()
}

fn svg(l: &Layout) -> String {
    crate::svg::layout_svg(l, &mut [], 72.0, &PageInfo::default()).unwrap().0
}

fn plain() -> TextStyle {
    text_style(false, false, Default::default(), None, TextAlign::Left, 0.0)
}

/// `text`'s lines with its marks read, wrapped to 40 mm at 12 pt when `wrap`.
fn marked(text: &str, wrap: bool, case: TextCase, style: TextStyle) -> DrawnText {
    drawn_text(text, true, str::to_string, case, wrap, 40.0, 12.0, style)
}

/// Each line's parts, as their text and `b`, `i` and colour.
fn parts(d: &DrawnText) -> Vec<Vec<(String, String)>> {
    let look = |(t, l): (&str, rustgis_map::layout::MarkLook)| {
        let color = l.color.map(|c| c.hex()).unwrap_or_default();
        (t.to_string(), format!("{}{}{color}", if l.bold { "b" } else { "" }, if l.italic { "i" } else { "" }))
    };
    d.words().lines().map(|(line, _)| line.parts().map(look).collect()).collect()
}

#[test]
fn a_bold_part_follows_the_rest_on_one_baseline() {
    let d = marked("Pico **2.892 m**", false, TextCase::None, plain());
    assert_eq!(parts(&d), [[("Pico ".to_string(), String::new()), ("2.892 m".to_string(), "b".to_string())]]);
    let (px, face) = (40.0, text::Face::default());
    let bold = text::Face { bold: true, ..face };
    let (line, _) = d.words().lines().next().unwrap();
    let pieces: Vec<_> = line.pieces(px, face, 0.0).collect();
    assert_eq!((pieces[0].face, pieces[1].face), (face, bold));
    assert_eq!((pieces[0].pen, pieces[1].pen), (0.0, text::styled_advance("Pico ", px, face, 0.0)));
    for p in &pieces {
        assert!((p.down + text::styled_base(px, p.face) - text::styled_base(px, face)).abs() < 1e-4, "one baseline");
    }
    // The page draws the two texts side by side, and nothing of the marks.
    let both = drawn(&page("Pico **2.892 m**", true, |_| {}));
    let mut apart = Pixmap::new(both.width(), both.height()).unwrap();
    apart.fill(tiny_skia::Color::WHITE);
    let (px, left) = (12.0 * 1.33 * (DPI / 96.0) as f32, (10.0 / 25.4 * DPI) as f32);
    let (cy, ink) = (left + px * 0.6, Rgba::rgb(0, 0, 0));
    let base = text::styled_base(px, face) - text::styled_base(px, bold);
    crate::canvas::with_canvas(&mut apart, |c| {
        text::styled_at(c, "Pico ", left, cy, px, ink, face, 0.0);
        text::styled_at(c, "2.892 m", left + text::styled_advance("Pico ", px, face, 0.0), cy + base, px, ink, bold, 0.0);
    });
    let differ = both.pixels().iter().zip(apart.pixels()).filter(|(a, b)| a.red().abs_diff(b.red()) > 48).count();
    let dark = both.pixels().iter().filter(|p| p.red() < 128).count();
    assert!(dark > 100 && differ <= dark / 50, "{differ} of {dark}");
}

#[test]
fn a_text_without_marks_draws_as_it_does_unread() {
    let note = "Rivers carry water from the hills to the sea, 2 * 3 {scale}.";
    for wraps in [false, true] {
        for how in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            let set = |k: &mut ElementKind| {
                if let ElementKind::Text { wrap, align, .. } = k {
                    (*wrap, *align) = (wraps, how);
                }
            };
            let (read, unread) = (page(note, true, set), page(note, false, set));
            assert!(drawn(&read).data() == drawn(&unread).data(), "{wraps} {how:?}");
            assert_eq!(svg(&read), svg(&unread), "{wraps} {how:?}");
        }
    }
    // Blank last lines take their room.
    for note in ["a\n\n", "\n", "a\n", "a\r\n\r\nb\n\n\n"] {
        for v in [TextVAlign::Middle, TextVAlign::Bottom] {
            let set = |k: &mut ElementKind| {
                if let ElementKind::Text { valign, .. } = k {
                    *valign = v;
                }
            };
            assert!(drawn(&page(note, true, set)).data() == drawn(&page(note, false, set)).data(), "{note:?} {v:?}");
        }
    }
    // Off, the marks are drawn as typed.
    assert!(svg(&page("a **b** {color=#ff0000}c{/color}", false, |_| {})).contains(">a **b** {color=#ff0000}c{/color}</text>"));
}

#[test]
fn a_coloured_part_draws_in_its_colour_alone() {
    let count = |pm: &Pixmap, near: fn((u8, u8, u8)) -> bool| {
        (0..pm.height()).flat_map(|y| (0..pm.width()).map(move |x| (x, y))).filter(|&(x, y)| near(rgb(pm, x, y))).count()
    };
    let red = |(r, g, b): (u8, u8, u8)| r > 200 && g < 60 && b < 60;
    let black = |(r, g, b): (u8, u8, u8)| r < 60 && g < 60 && b < 60;
    let pm = drawn(&page("mm {color=#ff0000}mm{/color}", true, |_| {}));
    let (r, k) = (count(&pm, red), count(&pm, black));
    assert!(r > 50 && k > 50, "{r} {k}");
    // A text of no visible colour of its own still draws its coloured part, and its loss is said.
    let clear = |k: &mut ElementKind| {
        if let ElementKind::Text { color, .. } = k {
            *color = Rgba::new(0, 0, 0, 0);
        }
    };
    let long = format!("a {{color=#ff0000}}{}{{/color}}", "m".repeat(80));
    let pm = drawn(&page(&long, true, clear));
    assert!(count(&pm, red) > 50 && count(&pm, black) == 0);
    let off = |marks: bool| text_losses(&page(&long, marks, clear), &[], DPI, &PageInfo::default()).iter().any(|l| l.off_page);
    assert!(off(true) && !off(false));
}

#[test]
fn a_marked_text_wraps_by_the_widths_it_draws() {
    let text = "Rivers **carry water from** the hills to *the sea*, and **towns grew up** along their banks.";
    let d = marked(text, true, TextCase::None, plain());
    assert_eq!(d.s.replace('\n', " "), text.replace('*', ""), "the words, their marks left out");
    let (px, spacing) = wrap_px(12.0, plain());
    let width = (40.0 * WRAP_PX_PER_MM) as f32;
    let widths: Vec<f32> = d.words().lines().map(|(l, _)| l.extent(px, plain().face, spacing).1).collect();
    assert!(widths.len() >= 3 && widths.iter().all(|w| *w <= width), "{widths:?}");
    // All bold breaks where a bold text of the same words does.
    let words = "Rivers carry water from the hills to the sea, and towns grew up along their banks.";
    let bold = text_style(true, false, Default::default(), None, TextAlign::Left, 0.0);
    assert_eq!(marked(&format!("**{words}**"), true, TextCase::None, plain()).s, wrapped(words, 40.0, 12.0, bold));
    // A word too wide, broken across lines, keeps its looks.
    let long = marked(&format!("{}**{}**", "a".repeat(40), "b".repeat(40)), true, TextCase::None, plain());
    let all: Vec<_> = parts(&long).concat();
    let of = |look: &str| all.iter().filter(|(_, l)| l == look).map(|(t, _)| t.as_str()).collect::<String>();
    assert_eq!((of(""), of("b")), ("a".repeat(40), "b".repeat(40)));
    assert!(long.s.lines().count() > 1);
}

/// The rows of the page `l` with dark ink, as (first, last) of each run of them.
fn inked_rows(l: &Layout) -> Vec<(u32, u32)> {
    let p = drawn(l);
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for y in 0..p.height() {
        if (0..p.width()).any(|x| p.pixel(x, y).is_some_and(|c| c.red() < 128)) {
            match runs.last_mut() {
                Some(last) if last.1 + 1 == y => last.1 = y,
                _ => runs.push((y, y)),
            }
        }
    }
    runs
}

/// A part in a size of its own (#5198) is drawn as a text of that size is, on its line's one
/// baseline, which is that of the line's largest part.
#[test]
fn a_part_in_its_own_size_shares_the_baseline() {
    for (text, scale) in [("Pico {size=6}HH{/size}", 1.0), ("Pico {size=24}HH{/size}", 2.0)] {
        let d = marked(text, false, TextCase::None, plain());
        let (line, _) = d.words().lines().next().unwrap();
        assert_eq!(line.scale(), scale, "{text}");
        let (px, face) = (40.0, text::Face::default());
        let pieces: Vec<_> = line.pieces(px, face, 0.0).collect();
        assert_eq!((pieces[0].px, pieces[1].px), (px, px * if scale == 1.0 { 0.5 } else { 2.0 }));
        assert_eq!(pieces[1].pen, text::styled_advance("Pico ", px, face, 0.0));
        let base = text::styled_base(px * scale, face);
        for p in &pieces {
            assert!((p.down + text::styled_base(p.px, face) - base).abs() < 1e-3, "{text}: one baseline");
        }
        assert_eq!(line.advance(px, face, 0.0), pieces[1].pen + text::styled_advance("HH", pieces[1].px, face, 0.0));
    }
    // Letters with no foot under the baseline end on it, whatever their size.
    let rows = inked_rows(&page("H{size=24}H{/size}{size=6}H{/size}", true, |_| {}));
    let alone = inked_rows(&page("{size=24}H{/size}", true, |_| {}));
    assert_eq!(rows, alone, "the smaller ones within the largest's rows");
}

/// Lines are as tall as their largest part, so a text all in one mark's size draws as a text of
/// that size, and a block of a title and a smaller line is centred by its own height.
#[test]
fn a_lines_height_is_its_largest_parts() {
    for v in [TextVAlign::Top, TextVAlign::Middle, TextVAlign::Bottom] {
        let set = |size: f64| {
            move |k: &mut ElementKind| {
                if let ElementKind::Text { size: own, valign, line_spacing, .. } = k {
                    (*own, *valign, *line_spacing) = (size, v, 1.4);
                }
            }
        };
        let (own, all) = (drawn(&page("HH\nHH\nHH", false, set(8.0))), drawn(&page("{size=8}HH\nHH\nHH{/size}", true, set(16.0))));
        let differ = own.pixels().iter().zip(all.pixels()).filter(|(a, b)| a.red().abs_diff(b.red()) > 16).count();
        assert!(differ == 0, "{v:?}: {differ} pixels");
    }
    let block = |text: &str, v| {
        let rows = inked_rows(&page(text, true, |k| {
            if let ElementKind::Text { valign, .. } = k {
                *valign = v;
            }
        }));
        (rows[0].0, rows[rows.len() - 1].1, rows)
    };
    let text = "H\n{size=6}H{/size}";
    let (top, _, rows) = block(text, TextVAlign::Top);
    let heights: Vec<u32> = rows.iter().map(|(a, b)| b - a + 1).collect();
    assert!(heights.len() == 2 && (heights[0] / 2).abs_diff(heights[1]) <= 1, "{heights:?}");
    // 12 and 6 points at 1.25: 22.5 points of block in a box of 60 mm, in pixels at 300 dpi.
    let free = 60.0 / 25.4 * DPI - 22.5 * 1.33 * DPI / 96.0;
    let (middle, _, _) = block(text, TextVAlign::Middle);
    let (bottom, _, _) = block(text, TextVAlign::Bottom);
    assert!((f64::from(middle - top) - free / 2.0).abs() <= 1.5, "{middle} {top} {free}");
    assert!((f64::from(bottom - top) - free).abs() <= 1.5, "{bottom} {top} {free}");
}

/// A sized part wraps, takes a halo and is told as cut off by the size it draws at.
#[test]
fn a_sized_part_is_measured_as_it_is_drawn() {
    let words = "Rivers carry water from the hills to the sea, and towns grew up along their banks.";
    let small = marked(&format!("{{size=6}}{words}{{/size}}"), true, TextCase::None, plain());
    assert_eq!(small.s, wrapped(words, 40.0, 6.0, plain()));
    assert!(small.s.lines().count() < wrapped(words, 40.0, 12.0, plain()).lines().count());
    // Its halo goes round it as round a text of its size.
    let halo = |size: f64| {
        move |k: &mut ElementKind| {
            if let ElementKind::Text { size: own, halo, color, .. } = k {
                (*own, halo.on, *color) = (size, true, Rgba::rgb(0, 0, 200));
            }
        }
    };
    let (own, all) = (drawn(&page("HH", false, halo(24.0))), drawn(&page("{size=24}HH{/size}", true, halo(12.0))));
    let differ = own.pixels().iter().zip(all.pixels()).filter(|(a, b)| a.red().abs_diff(b.red()) > 16).count();
    assert_eq!(differ, 0, "the halo");
    // Eight lines of 24 points need 106 mm, of 12 points 53 mm: only the first are cut by the box.
    let lines = ["H"; 8].join("\n");
    let losses = |text: &str| text_losses(&page(text, true, |_| {}), &[], DPI, &PageInfo::default());
    assert!(losses(&lines).is_empty());
    assert!(!losses(&format!("{{size=24}}{lines}{{/size}}")).is_empty());
    // The page stops at the first line past the box, so a larger one after it, which alone would
    // reach into it, isn't drawn either, and is told.
    let mut l = page("a\nb\nc\nd\n\n{size=24}TITLE{/size}", true, |_| {});
    l.elements[0].h = 18.6;
    let told = |l: &Layout| text_losses(l, &[], DPI, &PageInfo::default()).iter().map(|t| t.left_out).sum::<usize>();
    assert_eq!((inked_rows(&l).len(), told(&l)), (4, 1));
}

/// Lines of several sizes are where the page has them in an SVG, as far apart: a letter's foot is
/// on its line's baseline.
#[test]
fn an_svg_spaces_sized_lines_as_the_page_does() {
    for text in ["{size=24}H{/size}\n{size=8}H{/size}", "{size=8}H{/size}\n{size=24}H{/size}", "H\nH"] {
        let l = page(text, true, |_| {});
        let rows = inked_rows(&l);
        assert_eq!(rows.len(), 2, "{text}");
        let page = f64::from(rows[1].1 - rows[0].1) * 25.4 / DPI;
        let s = svg(&l);
        let ys: Vec<f64> = s.split("<tspan x=").skip(1).map(|t| t.split('"').nth(3).unwrap().parse().unwrap()).collect();
        assert_eq!(ys.len(), 2, "{s}");
        assert!((ys[1] - ys[0] - page).abs() < 0.2, "{text}: {ys:?}, {page} on the page");
        let foot = f64::from(rows[0].1 + 1) * 25.4 / DPI;
        assert!(!text.contains("size") || (ys[0] - foot).abs() < 0.2, "{text}: {ys:?}, {foot} on the page");
    }
    // A line in another size places the others so when it is empty too; a mark of the text's own
    // size changes nothing.
    let last = |text: &str| svg(&page(text, true, |_| {})).rsplit(r#" y=""#).next().unwrap().split('"').next().unwrap().to_string();
    assert_eq!(last("{size=24}\n{/size}H"), last("{size=24}H\n{/size}H"));
    assert_eq!(last("{size=12}H{/size}"), last("H"));
    assert_eq!(last("A{size=48}{pageName}{/size}B"), last("AB"));
    // A line past those a page draws moves none of them.
    let many = |end: &str| svg(&page(&format!("{}{end}", "H\n".repeat(200)), true, |_| {}));
    assert_eq!(many("{size=24}H{/size}"), many("H"));
    // Nor does one past the box's foot.
    let short = |end: &str| {
        let mut l = page(&format!("H\nH\nH\n{end}"), true, |_| {});
        l.elements[0].h = 5.0;
        svg(&l)
    };
    assert_eq!(short("{size=24}H{/size}"), short("H"));
    // One line much smaller than its text isn't over its box, nor off the page.
    let l = page("{size=8}H{/size}", true, |k| {
        if let ElementKind::Text { size, .. } = k {
            *size = 100.0;
        }
    });
    let foot = f64::from(inked_rows(&l)[0].1 + 1) * 25.4 / DPI;
    let s = svg(&l);
    let y: f64 = s.split("<text ").nth(1).unwrap().split('"').nth(3).unwrap().parse().unwrap();
    assert!((y - foot).abs() < 0.2, "{y}, {foot} on the page");
}

/// A letter past those a line draws doesn't make its line taller.
#[test]
fn a_letter_not_drawn_leaves_its_lines_height_alone() {
    let scale = |n: usize| {
        let d = marked(&format!("{}{{size=24}}H{{/size}}", "é".repeat(n)), false, TextCase::None, plain());
        d.words().lines().next().unwrap().0.scale()
    };
    assert_eq!((scale(text::MAX_LINE_CHARS - 1), scale(text::MAX_LINE_CHARS)), (2.0, 1.0));
}

/// A part with nothing in it, as an empty value's, leaves its line's height alone; an empty line
/// among sized ones is as tall as they are.
#[test]
fn an_empty_sized_part_does_not_raise_its_line() {
    let scales = |text: &str| -> Vec<f32> {
        let d = drawn_text(text, true, |t| t.replace("{none}", ""), TextCase::None, false, 40.0, 12.0, plain());
        d.words().lines().map(|(line, _)| line.scale()).collect()
    };
    assert_eq!(scales("A{size=48}{none}{/size}B"), [1.0]);
    assert_eq!(scales("{size=24}a\n\nb{/size}"), [2.0, 2.0, 2.0]);
}

/// A see-through halo is one coat round a line's parts: no darker where two meet.
#[test]
fn a_see_through_halo_is_one_coat_where_parts_meet() {
    let halo = |k: &mut ElementKind| {
        if let ElementKind::Text { halo, .. } = k {
            (halo.on, halo.color, halo.width) = (true, Some(Rgba::rgb(0, 0, 255).with_alpha(128)), 4.0);
        }
    };
    let pm = drawn(&page("n**n**n*n*n", true, halo));
    // One coat of half blue over white leaves the red at 127; a second takes it to 63, with none of
    // black ink's loss of blue.
    let twice = pm.pixels().iter().filter(|p| p.red() < 110 && p.blue() > 250).count();
    let once = pm.pixels().iter().filter(|p| p.red().abs_diff(127) < 3 && p.blue() > 250).count();
    assert!(once > 200 && twice == 0, "{once} once, {twice} twice");
}

/// A line draws 500 characters: the ones past them are left out from its end, whatever its parts.
#[test]
fn a_very_long_line_is_cut_at_its_end_alone() {
    let d = marked(&format!("{}**bold** end", "a".repeat(498)), false, TextCase::None, plain());
    let (line, _) = d.words().lines().next().unwrap();
    let drawn: Vec<_> = line.pieces(10.0, text::Face::default(), 0.0).map(|p| p.text.len()).collect();
    assert_eq!(drawn, [498, 2, 0]);
}

#[test]
fn a_marked_paragraph_justifies_to_the_edge() {
    let text = "Rivers **carry water from** the hills to *the sea*, and **towns grew up** along their banks.";
    let style = plain().justified(true);
    let d = marked(text, true, TextCase::None, style);
    let (px, spacing) = wrap_px(12.0, style);
    let width = (40.0 * WRAP_PX_PER_MM) as f32;
    let spread: Vec<_> = d.words().lines().filter(|(_, on)| *on).collect();
    assert_eq!(spread.len(), d.s.lines().count() - 1);
    assert!(!d.s.contains('*') && spread.iter().any(|(line, _)| line.parts().count() > 1), "{:?}", d.s);
    for (line, _) in spread {
        let pieces = spread_line(line, width, px, style.face, spacing).unwrap();
        let &(last, pen) = pieces.last().unwrap();
        assert!((pen + last.extent(px, style.face, spacing).1 - width).abs() < 0.5);
        assert_eq!(pieces.iter().flat_map(|(p, _)| p.parts()).map(|(t, _)| t).collect::<String>(), line.text);
    }
}

#[test]
fn tokens_and_case_keep_to_their_parts() {
    // A value's own marks are drawn, and one with the separator in it goes to its own part.
    for value in ["*v*", "a\u{1f}b", ""] {
        let calls = std::cell::Cell::new(0);
        let fill = |t: &str| {
            calls.set(calls.get() + 1);
            t.replace("{map}", value)
        };
        let d = drawn_text("{map} **{map}**", true, fill, TextCase::None, false, 40.0, 12.0, plain());
        assert_eq!(d.s, format!("{value} {value}"));
        assert_eq!(parts(&d)[0].iter().filter(|(_, l)| l == "b").map(|(t, _)| t.as_str()).collect::<String>(), value);
        assert_eq!(calls.get() == 1, !value.contains('\u{1f}'), "one pass over the layers");
    }
    let d = marked("straße **straße** x", false, TextCase::Upper, plain());
    assert_eq!(parts(&d)[0][1], ("STRASSE".to_string(), "b".to_string()));
    let d = marked("a\r\n\n**b\nc**", false, TextCase::None, plain());
    assert_eq!(d.s, "a\n\nb\nc");
    assert_eq!(parts(&d)[3], [("c".to_string(), "b".to_string())]);
}

#[test]
fn an_svg_writes_each_part_as_text() {
    let l = page("Pico **2.892 m** & *a*{color=#ff000080}b{/color}", true, |_| {});
    let s = svg(&l);
    let line = r##">Pico <tspan font-weight="bold">2.892 m</tspan> &amp; <tspan font-style="italic">a</tspan><tspan fill="#ff0000" fill-opacity="0.502">b</tspan></text>"##;
    assert!(s.contains(line) || s.contains(&line.replace("0.502", "0.50196")), "{s}");
    // A size is its part's, and its line is placed by the largest of them.
    let s = svg(&page("a\n{size=24}b{/size}c", true, |_| {}));
    let em = 12.0 * 1.33 / rustgis_map::layout::PT_PER_MM;
    let under = em * f64::from(text::styled_base(1.0, text::Face::default()));
    assert!(s.contains(&format!(r#"<tspan font-size="{}">b</tspan>c</tspan>"#, crate::svg::num(em * 2.0))), "{s}");
    let second = 10.0 + em * (0.6 * 2.0 + 1.25) + 2.0 * under;
    assert!(s.contains(&format!(r#" y="{}">"#, crate::svg::num(second))), "{second}: {s}");
    // An opaque part of a see-through text is opaque, and a halo keeps its one colour.
    let s = svg(&page("a{color=#ff0000}b{/color}", true, |k| {
        if let ElementKind::Text { color, halo, .. } = k {
            *color = Rgba::new(0, 0, 0, 128);
            halo.on = true;
        }
    }));
    assert_eq!(s.matches(r##"<tspan fill="#ff0000" fill-opacity="1">b</tspan>"##).count(), 1, "{s}");
    assert!(s.contains(">ab</text>"), "the halo's copy in one colour: {s}");
}

/// On a recording (a vector PDF) each part stays text, in its own colour, placed where the picture
/// of the page draws it.
#[test]
fn a_recorded_marked_text_stays_text() {
    use crate::vector::Item;
    let l = page("Pico **2.892 m** {color=#ff0000}red{/color}", true, |_| {});
    let info = PageInfo::default();
    let png = render(&l, &mut [], 150.0, &info).unwrap();
    let (drawing, _) = render_drawing(&l, &mut [], 150.0, &info).unwrap();
    let (_, _, items) = drawing.finish();
    let mut replayed = Pixmap::new(png.width(), png.height()).unwrap();
    crate::vector::replay(&items, &mut replayed, Transform::identity());
    let items = crate::vector::without_layers(items);
    let runs: Vec<_> = items.iter().filter_map(|i| if let Item::Glyphs(r) = i { Some(r) } else { None }).collect();
    let text: String = runs.iter().flat_map(|r| r.glyphs.iter().map(|g| g.ch)).collect();
    assert_eq!(text, "Pico 2.892 m red");
    let differ = png.pixels().iter().zip(replayed.pixels()).filter(|(a, b)| {
        let (a, b) = (a.demultiply(), b.demultiply());
        a.red().abs_diff(b.red()).max(a.green().abs_diff(b.green())).max(a.blue().abs_diff(b.blue())) > 48
    });
    let share = differ.count() as f64 / png.pixels().len() as f64;
    assert!(share < 0.005, "{:.3}% of pixels differ", share * 100.0);
}

/// A part's letters are those the whole text has in its case: the last sigma of a word has its own.
#[test]
fn a_part_takes_its_case_within_its_word() {
    let d = marked("Ο**Σ** ΟΔ*ΟΣ* Straß**ß**", false, TextCase::Lower, plain());
    assert_eq!(d.s, "ΟΣ ΟΔΟΣ Straßß".to_lowercase());
    let d = marked("Ο**Σ** ß**ß**a", false, TextCase::Upper, plain());
    assert_eq!(d.s, "ΟΣ SSSSA");
    assert_eq!(parts(&d)[0].iter().filter(|(_, l)| l == "b").map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["Σ", "SS"]);
}

/// A part in a clear colour takes its room and draws nothing: no halo alone, and no loss told.
#[test]
fn a_clear_part_draws_nothing_and_loses_nothing() {
    let clear = format!("{{color=#00000000}}{}{{/color}}", "m".repeat(80));
    let losses = |text: &str, set: fn(&mut ElementKind)| text_losses(&page(text, true, set), &[], 96.0, &PageInfo::default());
    assert!(losses(&"m".repeat(80), |_| ())[0].off_page);
    assert_eq!(losses(&clear, |_| ()), []);
    assert_eq!(losses(&format!("a{clear}"), |_| ()), []);
    assert!(losses(&format!("{clear}a"), |_| ())[0].off_page, "what follows it is still pushed off");
    // Past its box, clear lines aren't missed; lines with ink are.
    let tall = |mark: &str| format!("a\n{mark}{}{{/color}}", "b\n".repeat(40));
    assert_eq!(losses(&tall("{color=#00000000}"), |_| ()), []);
    assert!(losses(&tall("{color=#A8431F}"), |_| ())[0].below_box);
    // An outline shows it whatever its colour.
    let outlined = |k: &mut ElementKind| {
        if let ElementKind::Text { outline, .. } = k {
            *outline = Some(rustgis_map::layout::TextOutline { color: Rgba::rgb(0, 0, 0), width: 1.0, color_unread: false });
        }
    };
    assert!(losses(&clear, outlined)[0].off_page);
    let halo = |k: &mut ElementKind| {
        if let ElementKind::Text { halo, .. } = k {
            (halo.on, halo.color, halo.width) = (true, Some(Rgba::rgb(0, 0, 255)), 2.0);
        }
    };
    let blue = |text: &str| drawn(&page(text, true, halo)).pixels().iter().filter(|p| p.red() < 100 && p.blue() > 200).count();
    assert!(blue("{color=#A8431F}mm{/color}") > 100);
    assert_eq!(blue("{color=#A8431F00}mm{/color}"), 0);
    assert!(svg(&page("a{color=#A8431F00}mm{/color}", true, halo)).contains(r#"<tspan fill="none" stroke="none">mm</tspan>"#));
}

/// The wrap stops at the line past the limit: ink after a clear one is still told, and a clear
/// rest isn't.
#[test]
fn ink_past_a_clear_last_line_is_told() {
    let wrapped = |k: &mut ElementKind| {
        if let ElementKind::Text { wrap, size, .. } = k {
            (*wrap, *size) = (true, 2.0);
        }
    };
    let told = |end: &str| {
        let text = format!("{{color=#00000000}}{}{{/color}}{end}", "x\n".repeat(230));
        let mut l = page(&text, true, wrapped);
        l.elements[0].h = 2000.0;
        text_losses(&l, &[], 96.0, &PageInfo::default())
    };
    let losses = told("seen");
    assert!(losses.len() == 1 && losses[0].past_limit && losses[0].at_least && losses[0].left_out == 1, "{losses:?}");
    assert_eq!(told("{color=#A8431F00}clear{/color}"), []);
}

/// A spread line that ends in a clear part reaches off the page only where its ink does.
#[test]
fn a_spread_line_is_off_the_page_by_its_ink() {
    let losses = |last: &str| {
        let text = format!("one two {{color={last}}}three{{/color}} moremore");
        let mut l = page(&text, true, |k| {
            if let ElementKind::Text { wrap, justify, .. } = k {
                (*wrap, *justify) = (true, true);
            }
        });
        // The box's right edge, where the word is spread to, is 2 mm off the page.
        l.elements[0].x = 62.0;
        text_losses(&l, &[], 96.0, &PageInfo::default()).iter().filter(|t| t.off_page).count()
    };
    let d = marked("one two three moremore", true, TextCase::None, plain().justified(true));
    assert_eq!((d.s.lines().next(), d.spread.first()), (Some("one two three"), Some(&true)));
    assert_eq!((losses("#A8431F"), losses("#A8431F00")), (1, 0));
}

/// A part that shows in a clear text has the text's halo, which its clear parts don't.
#[test]
fn a_part_that_shows_in_a_clear_text_has_its_halo() {
    let set = |k: &mut ElementKind| {
        if let ElementKind::Text { color, halo, .. } = k {
            *color = Rgba::rgb(0, 0, 0).with_alpha(0);
            (halo.on, halo.color, halo.width) = (true, Some(Rgba::rgb(0, 0, 255)), 2.0);
        }
    };
    let blue = |text: &str| {
        let pm = drawn(&page(text, true, set));
        pm.pixels().iter().filter(|p| p.red() < 100 && p.blue() > 200).count()
    };
    let alone = blue("{color=#A8431F}mm{/color}");
    assert!(alone > 100, "{alone}");
    assert_eq!(blue("{color=#A8431F}mm{/color} mmm"), alone);
    assert_eq!(blue("mm"), 0);
    let out = svg(&page("{color=#A8431F}mm{/color} n", true, set));
    let halo = out.split("aria-hidden").nth(1).unwrap().split("</g>").next().unwrap();
    assert!(halo.contains(r#" fill="none" stroke="none" stroke-width"#), "{halo}");
    assert!(halo.contains(r##"<tspan fill="#0000ff" stroke="#0000ff">mm</tspan>"##), "{halo}");
}

/// A turned text has room for the halo of the part that shows, its own colour clear or not.
#[test]
fn a_turned_clear_text_keeps_the_halo_of_its_part() {
    let turned = |clear: bool| {
        drawn(&page("{color=#A8431F}mm{/color}", true, |k| {
            if let ElementKind::Text { color, halo, rotation, .. } = k {
                *color = if clear { Rgba::rgb(0, 0, 0).with_alpha(0) } else { Rgba::rgb(0, 0, 0) };
                *rotation = 30.0;
                (halo.on, halo.color, halo.width) = (true, Some(Rgba::rgb(0, 0, 255)), 10.0);
            }
        }))
    };
    assert!(turned(true).data() == turned(false).data(), "the halo is cut");
}

fn polygon_page(text: &str) -> Layout {
    page(text, true, |k| {
        if let ElementKind::Text { flow_polygon, .. } = k {
            *flow_polygon = Some(rustgis_map::layout::FlowPolygon::new(vec![(0., 0.), (1., 0.), (1., 1.), (0., 1.)]).unwrap());
        }
    })
}

#[test]
fn polygon_ink_includes_outlines_and_skips_clear_marks() {
    let losses = |l: &Layout| text_losses(l, &[], 96., &PageInfo::default());
    let clear = format!("{{color=#00000000}}{}{{/color}}", "clear ".repeat(120));
    let mut l = polygon_page(&clear);
    l.elements[0].x = -12.;
    assert!(losses(&l).is_empty());
    let mixed = polygon_page(&format!("{clear}visible"));
    assert_eq!(losses(&mixed)[0].flow.unwrap().words, 1);
    let mut l = polygon_page("M");
    l.elements[0].x = -2.4;
    if let ElementKind::Text { outline, .. } = &mut l.elements[0].kind {
        *outline = Some(rustgis_map::layout::TextOutline { color: Rgba::rgb(0, 0, 0), width: 5., color_unread: false });
    }
    assert!(losses(&l).iter().any(|loss| loss.off_page));
    l.elements[0].x = 0.;
    assert!(losses(&l).is_empty());
}

/// Parts in other sizes in a polygon (#5198): what doesn't fit is counted, letters are looked for
/// where their own size puts them, and the SVG has the sizes, on one baseline along a row.
#[test]
fn polygon_text_is_measured_in_its_parts_sizes() {
    let losses = |l: &Layout| text_losses(l, &[], 96., &PageInfo::default());
    // At the page's top edge, which a large letter's middle, that of the text's size, would pass.
    let mut l = polygon_page("{size=80}M{/size}");
    l.elements[0].y = 0.;
    assert!(losses(&l).is_empty());
    l.elements[0].y = -10.;
    assert!(losses(&l).iter().any(|loss| loss.off_page));
    // The same words that fit at the text's size.
    let words = "one two three four five six ";
    assert!(losses(&polygon_page(words)).is_empty());
    let large = losses(&polygon_page("one two three {size=60}four five six{/size}"));
    assert!(large[0].flow.is_some_and(|flow| flow.words > 0 && !flow.limited));
    // Two columns, side by side.
    let mut l = polygon_page("one two {size=24}Big{/size}");
    if let ElementKind::Text { flow_polygon, .. } = &mut l.elements[0].kind {
        let ring = vec![(0., 0.), (0.48, 0.), (0.48, 0.9), (0.52, 0.9), (0.52, 0.), (1., 0.), (1., 1.), (0., 1.)];
        *flow_polygon = Some(rustgis_map::layout::FlowPolygon::new(ring).unwrap());
    }
    let out = svg(&l);
    let texts: Vec<&str> = out.split("<text ").skip(1).collect();
    assert_eq!(texts.len(), 2, "{out}");
    let y = |t: &str| t.split(" y=\"").nth(1).and_then(|t| t.split('"').next()).unwrap().to_string();
    assert_eq!(y(texts[0]), y(texts[1]), "{out}");
    let em = |t: &str| t.rsplit("font-size=\"").next().and_then(|t| t.split('"').next()).unwrap().parse::<f64>().unwrap();
    assert!(texts[1].contains("Big") && (em(texts[1]) / em(texts[0]) - 2.).abs() < 0.01, "{out}");
}

#[test]
fn polygon_halo_is_one_coat_behind_all_lines() {
    let mut l = polygon_page("First\nSecond");
    if let ElementKind::Text { halo, .. } = &mut l.elements[0].kind {
        (halo.on, halo.color, halo.width) = (true, Some(Rgba::rgb(0, 0, 255)), 2.);
    }
    let out = svg(&l);
    assert_eq!(out.matches("aria-hidden").count(), 1);
    let (behind, front) = out.split_once("</g>").unwrap();
    for word in ["First", "Second"] {
        assert!(behind.contains(word) && front.contains(word));
    }
}
