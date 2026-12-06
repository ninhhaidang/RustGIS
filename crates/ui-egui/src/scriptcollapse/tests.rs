#![allow(clippy::single_range_in_vec_init, reason = "the expected lists are lists of ranges, some of one")]

use std::ops::RangeInclusive;

use egui::accesskit::Role;
use egui::text::{CCursor, CCursorRange};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::{Collapsed, collapse};
use crate::RustGisApp;

/// Every character one wide.
fn cut(script: &str, wrap: f32, open: &[RangeInclusive<usize>]) -> Collapsed {
    collapse(script, wrap, open, |_| 1.0)
}

/// What each collapsed line hides.
fn hidden(script: &str, wrap: f32) -> Vec<&str> {
    cut(script, wrap, &[]).ranges.into_iter().map(|r| &script[r]).collect()
}

#[test]
fn a_line_that_fits_is_left_whole() {
    assert_eq!(cut("", 10.0, &[]), Collapsed::default());
    assert_eq!(cut("abc\n\n0123456789\n", 10.0, &[]), Collapsed::default());
}

#[test]
fn a_line_one_character_over_keeps_its_beginning_and_room_for_the_ellipsis() {
    let c = cut("0123456789A", 10.0, &[]);
    assert_eq!(c.lines, [(0, 9)]);
    assert_eq!(c.ranges, [9..11]);
}

#[test]
fn line_ends_are_never_hidden() {
    assert_eq!(hidden("0123456789AB\r\nshort\r\n# a long comment\n\nlast long line", 10.0), ["9AB", "comment", " line"]);
}

#[test]
fn a_line_is_cut_between_characters() {
    assert_eq!(hidden("ñandúñandúñandú", 10.0), ["úñandú"]);
    // Wide characters count their own width.
    let c = collapse("地圖地圖地圖地圖", 10.0, &[], |c| if c == '…' { 1.0 } else { 2.0 });
    assert_eq!(c.lines, [(0, 4)]);
}

#[test]
fn the_open_lines_are_left_whole() {
    let script = "0123456789AB\n0123456789CD\n0123456789EF";
    let lines = |open: &[RangeInclusive<usize>]| cut(script, 10.0, open).lines.iter().map(|l| l.0).collect::<Vec<_>>();
    assert_eq!(lines(&[]), [0, 1, 2]);
    assert_eq!(lines(&[1..=1]), [0, 2]);
    assert_eq!(lines(&[0..=1]), [2]);
    assert_eq!(lines(&[0..=0, 2..=2]), [1]);
}

#[test]
fn a_line_within_the_half_point_egui_allows_is_left_whole() {
    assert_eq!(collapse("xxxxxxxxxx", 10.0, &[], |_| 1.04), Collapsed::default());
    assert_eq!(collapse("xxxxxxxxxx", 10.0, &[], |_| 1.06).lines.len(), 1);
}

/// A box too narrow for one character beside the `…` wraps as it did: a line hidden whole would
/// take no height.
#[test]
fn a_line_with_nothing_left_to_show_is_not_collapsed() {
    assert_eq!(cut("abcdef", 1.5, &[]), Collapsed::default());
}

/// Laid out by egui, in the box's font: a line is collapsed exactly when it would wrap, and then
/// takes one row, with its text and the next line's place kept.
#[test]
fn a_collapsed_line_takes_one_row_of_the_laid_out_text() {
    for ppp in [1.0_f32, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        ctx.run_ui(Default::default(), |ui| {
            let palette = crate::scriptcolor::Palette::of(&crate::theme::Tokens::light());
            let wrap = 300.0;
            let head = "map.add {\"data\":\"";
            let mut lines: Vec<String> = (20..80).map(|n| "x".repeat(n)).collect();
            lines.extend((20..80).map(|n| format!("{head}{}", "y".repeat(n))));
            for n in [400, 39_000, 1_000_000] {
                lines.push(format!("{head}{}", "z".repeat(n)));
                lines.push(format!("{head}{}", "ab cd, ".repeat(n / 7)));
            }
            // Control characters, drawn as a stand-in one cell wide.
            lines.extend((10..60).map(|n| format!("{}{}", "\u{1b}\u{c}".repeat(n / 2), "x".repeat(200))));
            // Characters the fonts here lack, and tabs.
            lines.extend((10..60).map(|n| "地".repeat(n)));
            lines.extend((5..30).map(|n| "a\t".repeat(n)));
            lines.extend((10..60).map(|n| format!("{head}{}", "é—".repeat(n))));
            for line in lines {
                let script = format!("above\n{line}\nbelow");
                let plain = crate::scriptcolor::layout(ui, &script, &[], palette, wrap, &[]);
                let c = super::measure(ui, &script, wrap, &[]);
                let galley = crate::scriptcolor::layout(ui, &script, &[], palette, wrap, &c.ranges);
                let what =
                    format!("ppp {ppp}, {} characters starting {:?}", line.chars().count(), line.chars().take(20).collect::<String>());
                assert_eq!(c.lines.len(), usize::from(plain.rows.len() > 3), "collapsed when it wraps: {what}");
                assert_eq!(galley.rows.len(), 3, "{what}");
                assert_eq!(galley.text(), script, "{what}");
                assert!(galley.rect.width() <= wrap + 0.5, "{what}: {}", galley.rect.width());
                let below = script.chars().count() - "below".len();
                let row = |index: usize| galley.pos_from_cursor(CCursor::new(index)).min.y;
                assert_eq!(row(0) + 2.0 * (row(6) - row(0)), row(below), "{what}");
            }
        })
        .textures_delta
        .clear();
    }
}

fn box_id() -> egui::Id {
    egui::Id::unique("script_text")
}

/// The Script pane alone, with `script` in its box.
fn pane(script: &str) -> Harness<'static, RustGisApp> {
    let mut app = RustGisApp::with_sample();
    app.workflow.script = script.into();
    let mut h = Harness::builder()
        .with_size(egui::vec2(500.0, 700.0))
        .build_ui_state(|ui, app: &mut RustGisApp| crate::analysispane::script_pane(app, ui, &crate::theme::Tokens::light()), app);
    h.run();
    h
}

fn box_height(h: &Harness<'static, RustGisApp>) -> f32 {
    h.get_by_role(Role::MultilineTextInput).rect().height()
}

fn turn_on(h: &mut Harness<'static, RustGisApp>) {
    h.get_by_label("Collapse long lines").click();
    h.run();
}

/// The box focused with its cursor from character `a` to `b`.
fn select(h: &mut Harness<'static, RustGisApp>, a: usize, b: usize) {
    crate::widgets::set_cursor_range(&h.ctx, box_id(), CCursorRange::two(CCursor::new(a), CCursor::new(b)));
    h.ctx.memory_mut(|m| m.request_focus(box_id()));
    h.run();
}

/// A selection that ends at a line's start holds nothing of that line: it opens only with the
/// cursor on it.
#[test]
fn a_selection_up_from_a_lines_start_leaves_that_line_collapsed() {
    let mut h = pane(&format!("# a\n# b\nmap.zoomFull {{\"x\":\"{}\"}}", "y".repeat(1200)));
    turn_on(&mut h);
    select(&mut h, 8, 4);
    assert!(box_height(&h) < SHORT, "the cursor above it: {}", box_height(&h));
    select(&mut h, 4, 8);
    assert!(box_height(&h) > TALL, "the cursor on it: {}", box_height(&h));
}

fn blur(h: &mut Harness<'static, RustGisApp>) {
    h.ctx.memory_mut(|m| m.surrender_focus(box_id()));
    h.run();
}

/// Twenty rows or so of the long line, between two short ones.
fn long() -> String {
    format!("# a\nmap.zoomFull {{\"x\":\"{}needle\"}}\n# b", "y".repeat(1200))
}

/// The box's height with the long line wrapped: it grows to the room the pane leaves.
const TALL: f32 = 300.0;
/// With it collapsed the box keeps its ten rows or so.
const SHORT: f32 = 220.0;

#[test]
fn the_box_is_as_before_until_the_checkbox_is_ticked() {
    let mut h = pane(&long());
    assert!(box_height(&h) > TALL, "{}", box_height(&h));
    turn_on(&mut h);
    assert!(box_height(&h) < SHORT, "{}", box_height(&h));
    turn_on(&mut h);
    assert!(box_height(&h) > TALL, "{}", box_height(&h));
}

#[test]
fn the_line_with_the_cursor_or_selection_shows_whole_while_the_box_has_the_focus() {
    let mut h = pane(&long());
    turn_on(&mut h);
    select(&mut h, 1, 1);
    assert!(box_height(&h) < SHORT, "the cursor on a short line");
    select(&mut h, 8, 8);
    assert!(box_height(&h) > TALL, "the cursor on the long line");
    select(&mut h, 1, 8);
    assert!(box_height(&h) > TALL, "a selection into it");
    blur(&mut h);
    assert!(box_height(&h) < SHORT, "no focus");
    assert_eq!(h.state().workflow.script, long());
}

#[test]
fn the_down_arrow_goes_into_a_collapsed_line_and_opens_it() {
    let mut h = pane(&long());
    turn_on(&mut h);
    select(&mut h, 1, 1);
    h.key_press(egui::Key::ArrowDown);
    h.run();
    let at = crate::widgets::cursor_range(&h.ctx, box_id()).map(|r| r.primary.index.0);
    assert!(at.is_some_and(|i| (4..20).contains(&i)), "on the line's beginning: {at:?}");
    assert!(box_height(&h) > TALL);
}

#[test]
fn typing_past_a_row_keeps_the_line_open() {
    let mut h = pane("# a");
    turn_on(&mut h);
    select(&mut h, 3, 3);
    h.get_by_role(Role::MultilineTextInput).type_text(&"y".repeat(1200));
    h.run();
    assert!(box_height(&h) > TALL);
}

#[test]
fn the_current_match_of_the_find_bar_opens_its_line() {
    let mut h = pane(&long());
    turn_on(&mut h);
    select(&mut h, 1, 1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    h.run();
    assert!(box_height(&h) < SHORT, "no query yet");
    h.event(egui::Event::Text("needle".into()));
    h.run();
    assert!(box_height(&h) > TALL, "the match is in the hidden part");
    h.key_press(egui::Key::Escape);
    h.run();
    h.run();
    assert!(box_height(&h) > TALL, "closed from its field, the match stays selected");
}

/// A selection dragged with the mouse doesn't jump: nothing opens or closes while it is down.
#[test]
fn nothing_opens_while_the_mouse_is_down() {
    let mut h = pane(&long());
    turn_on(&mut h);
    let first = h.get_by_role(Role::MultilineTextInput).rect().min + egui::vec2(20.0, 8.0);
    let second = first + egui::vec2(0.0, 14.0);
    let press = |h: &mut Harness<'static, RustGisApp>, pressed| {
        h.event(egui::Event::PointerButton { pos: second, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.step();
        h.step();
    };
    h.event(egui::Event::PointerMoved(second));
    h.step();
    press(&mut h, true);
    assert!(box_height(&h) < SHORT, "{}", box_height(&h));
    press(&mut h, false);
    h.run();
    assert!(box_height(&h) > TALL, "released on it: {}", box_height(&h));
}

#[test]
fn the_checkbox_stays_for_another_project_and_after_clear() {
    let mut h = pane(&long());
    turn_on(&mut h);
    h.get_by_label("Clear").click();
    h.run();
    assert!(h.state().workflow.script_collapse);
    h.state_mut().workflow.script = "# kept?".into();
    h.state_mut().session.opened += 1;
    h.run();
    assert_eq!(h.state().workflow.script, "", "the pane started over");
    assert!(h.state().workflow.script_collapse);
}

/// Whether the box's cursor shows above the buttons under it, and where both are.
fn cursor_in_view(h: &Harness<'static, RustGisApp>) -> (bool, String) {
    let cursor = h.output().platform_output.ime.as_ref().map(|i| i.cursor_rect);
    let buttons = h.get_by_label("Run").rect().top();
    (cursor.is_some_and(|c| c.top() > 0.0 && c.bottom() < buttons), format!("{cursor:?}, the buttons at {buttons}"))
}

/// What is below a line that closes moves up: the box follows the cursor there.
#[test]
fn the_cursor_stays_in_view_when_it_leaves_an_open_long_line() {
    let line = format!("map.zoomFull {{\"x\":\"{}\"}}", "y".repeat(3000));
    let mut h = pane(&format!("# a\n{line}\n{}", "# b\n".repeat(60)));
    turn_on(&mut h);
    let end = 4 + line.chars().count();
    select(&mut h, end, end);
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    h.key_press(egui::Key::ArrowDown);
    h.run();
    h.run();
    let (seen, what) = cursor_in_view(&h);
    assert!(seen, "{what}");
}

/// A click on the `…`, or past it, opens the line with the cursor where the click was, not at the
/// far end of what was hidden.
#[test]
fn a_click_on_the_ellipsis_puts_the_cursor_beside_it() {
    let mut h = pane(&long());
    turn_on(&mut h);
    let mark = h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == "…" => Some(t.galley.rect.translate(t.pos.to_vec2())),
        _ => None,
    });
    assert!(mark.is_some(), "a collapsed line");
    let mark = mark.unwrap_or(egui::Rect::NOTHING);
    h.event(egui::Event::PointerMoved(mark.center()));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: mark.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run();
    let at = crate::widgets::cursor_range(&h.ctx, box_id()).map(|r| (r.primary.index.0, r.secondary.index.0));
    assert!(at.is_some_and(|(a, b)| a == b && (20..90).contains(&a)), "{at:?}");
    assert!(box_height(&h) > TALL, "the line opened");
}

#[test]
#[ignore = "a measurement, run by hand"]
fn measure_cost() {
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |ui| {
        for script in ["map.zoomFull {\"a\": 1} # aaaaaaaaaa\n".repeat(28_000), "# abc\n".repeat(170_000)] {
            super::measure(ui, &script, 400.0, &[]);
            let t = std::time::Instant::now();
            for _ in 0..20 {
                super::measure(ui, &script, 400.0, &[]);
            }
            println!("{} bytes: {:?} a frame", script.len(), t.elapsed() / 20);
        }
    })
    .textures_delta
    .clear();
}

/// A paste that moves the cursor to the end of another long line: it opens, and the box follows
/// the cursor there.
#[test]
fn the_cursor_stays_in_view_when_a_paste_ends_on_a_long_line() {
    let mut h = pane("# a");
    turn_on(&mut h);
    select(&mut h, 3, 3);
    h.event(egui::Event::Paste(format!("\nmap.zoomFull\nmap.add {{\"x\":\"{}\"}}", "y".repeat(3000))));
    h.run();
    h.run();
    let (seen, what) = cursor_in_view(&h);
    assert!(seen, "{what}");
}

/// The `…` is drawn whole: egui clips the box's text to its widest row, and with every line short
/// or collapsed that is where the beginnings end.
#[test]
fn the_ellipsis_is_not_clipped_away() {
    let mut h = pane(&long());
    turn_on(&mut h);
    let marks: Vec<(egui::Rect, egui::Rect)> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "…" => Some((t.galley.rect.translate(t.pos.to_vec2()), s.clip_rect)),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert!(marks[0].1.contains_rect(marks[0].0), "drawn at {:?}, clipped to {:?}", marks[0].0, marks[0].1);
}

/// A click below an open long line closes it as the button comes up: the box follows the cursor.
#[test]
fn the_cursor_stays_in_view_when_a_click_closes_the_line_above_it() {
    let line = format!("map.zoomFull {{\"x\":\"{}\"}}", "y".repeat(3000));
    let mut h = pane(&format!("# a\n{line}\n{}", "# b\n".repeat(60)));
    turn_on(&mut h);
    let end = 4 + line.chars().count();
    select(&mut h, end, end);
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    // Down past the line's end, so short lines show below it.
    let over = h.get_by_label("Run").rect().top() - 150.0;
    h.event(egui::Event::PointerMoved(egui::pos2(100.0, over)));
    h.step();
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Default::default(),
    });
    h.run();
    let below = egui::pos2(60.0, h.get_by_label("Run").rect().top() - 80.0);
    h.event(egui::Event::PointerMoved(below));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: below, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.step();
    }
    h.run();
    let at = crate::widgets::cursor_range(&h.ctx, box_id()).map(|r| r.primary.index.0);
    assert!(at.is_some_and(|i| i > end), "the click was below the long line: {at:?}");
    let (seen, what) = cursor_in_view(&h);
    assert!(seen, "{what}");
}
