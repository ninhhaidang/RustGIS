//! Elements whose drawn box runs past the page's edge (#3389).

use super::*;
use rustgis_map::layout::{
    Background, FRAME_BORDER_COLOR, FRAME_BORDER_WIDTH, FrameShape, INDICATOR_COLOR, INDICATOR_WIDTH, LineDir, LineHead,
};

fn line(width: f64, dir: LineDir) -> ElementKind {
    ElementKind::Line { color: Rgba::rgb(0, 0, 0), width, dir, head: Default::default(), dash: None, points: Vec::new() }
}

fn rectangle(outline: Rgba, width: f64) -> ElementKind {
    ElementKind::Rectangle { fill: Rgba::rgb(200, 200, 200), outline, width, radius: 0.0, dash: None }
}

fn frame() -> ElementKind {
    ElementKind::MapFrame {
        map: "Map".into(),
        center: Coord::new(0.0, 0.0),
        scale: 1e8,
        shape: FrameShape::Rectangle,
        grid: None,
        grids: Vec::new(),
        sections: Vec::new(),
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
        border_color: FRAME_BORDER_COLOR,
        border_width: FRAME_BORDER_WIDTH,
        bearing: 0.0,
        pitch: 0.0,
    }
}

/// A 100 × 80 mm page holding one element.
fn page(at: (f64, f64, f64, f64), kind: ElementKind) -> (Layout, u32) {
    let mut l = Layout::new("Page", 100.0, 80.0);
    let id = l.add("It", at, kind);
    (l, id)
}

fn off(at: (f64, f64, f64, f64), kind: ElementKind) -> Option<OffPage> {
    let (l, id) = page(at, kind);
    l.element(id).and_then(|e| element_off_page(&l, e))
}

#[test]
fn an_element_inside_the_page_is_not_off_it() {
    assert_eq!(off((10.0, 10.0, 50.0, 30.0), rectangle(Rgba::rgb(0, 0, 0), 1.0)), None);
    assert_eq!(off((0.0, 0.0, 100.0, 80.0), rectangle(Rgba::TRANSPARENT, 1.0)), None, "the page's own box");
    assert_eq!(off((10.0, 40.0, 90.0, 0.0), line(1.0, LineDir::Horizontal)), None);
}

#[test]
fn a_line_past_the_right_edge_says_how_far() {
    // A horizontal line 70.2 mm long from x 70: its butt ends stop at its box's.
    let o = off((70.0, 40.0, 70.2, 0.0), line(2.0, LineDir::Horizontal)).unwrap();
    assert!(!o.whole && !o.frame);
    assert_eq!(o.past, [0.0, 0.0, 70.0 + 70.2 - 100.0, 0.0]);
    assert_eq!(
        element_off_page_notice(&o),
        format!(
            "\"It\" ({}) runs 40.2 mm past the page's right edge, so an export cuts it there; move it inside the page or make it smaller",
            o.id
        )
    );
    // Its stroke runs along its direction only: a horizontal line in a box taller than the page
    // is drawn across the box's middle.
    assert_eq!(off((10.0, -50.0, 50.0, 180.0), line(1.0, LineDir::Horizontal)), None);
    // A vertical one in that box runs off the top and the bottom.
    let o = off((10.0, -50.0, 50.0, 180.0), line(1.0, LineDir::Vertical)).unwrap();
    assert_eq!(o.past, [0.0, 50.0, 0.0, 50.0]);
    assert!(element_off_page_notice(&o).contains("past the page's top edge and "), "{}", element_off_page_notice(&o));
    assert!(element_off_page_notice(&o).contains("past its bottom edge"));
}

#[test]
fn a_shapes_outline_counts_only_when_it_is_drawn() {
    // Flush with the left edge: half a 4 pt outline lies past it.
    let o = off((0.0, 10.0, 20.0, 20.0), rectangle(Rgba::rgb(0, 0, 0), 4.0)).unwrap();
    assert!((o.past[0] - 2.0 * 25.4 / 72.0).abs() < 1e-9, "{:?}", o.past);
    assert_eq!(off((0.0, 10.0, 20.0, 20.0), rectangle(Rgba::TRANSPARENT, 4.0)), None, "no outline drawn");
    assert_eq!(off((0.0, 10.0, 20.0, 20.0), rectangle(Rgba::rgb(0, 0, 0), 0.0)), None, "a zero-width outline");
}

#[test]
fn a_background_widens_the_box() {
    let (mut l, id) = page((2.0, 10.0, 20.0, 20.0), ElementKind::north_arrow(0));
    assert_eq!(l.element(id).and_then(|e| element_off_page(&l, e)), None);
    if let Some(e) = l.element_mut(id) {
        e.background = Some(Background { padding: 3.0, ..Background::filled(Rgba::rgb(255, 255, 255)) });
    }
    let o = l.element(id).and_then(|e| element_off_page(&l, e)).unwrap();
    assert!((o.past[0] - 1.0).abs() < 1e-9, "{:?}", o.past);
}

#[test]
fn an_element_wholly_off_the_page_is_left_out() {
    let o = off((120.0, 10.0, 20.0, 20.0), rectangle(Rgba::TRANSPARENT, 0.0)).unwrap();
    assert!(o.whole);
    assert_eq!(
        element_off_page_notice(&o),
        format!("\"It\" ({}) is off the page, so an export leaves it out; move it onto the page", o.id)
    );
}

#[test]
fn a_map_frame_is_said_only_when_more_than_half_of_it_is_off() {
    // A frame bleeding a little past the edge, as a full-page frame may.
    assert_eq!(off((-2.0, -2.0, 104.0, 84.0), frame()), None);
    assert_eq!(off((60.0, 10.0, 60.0, 40.0), frame()), None, "a third off");
    let o = off((75.0, 10.0, 60.0, 40.0), frame()).unwrap();
    assert!(o.frame && !o.whole);
    assert!(element_off_page_notice(&o).starts_with("More than half of the map frame \"It\""), "{}", element_off_page_notice(&o));
    assert!(off((200.0, 10.0, 60.0, 40.0), frame()).unwrap().whole);
}

#[test]
fn hidden_texts_and_scale_bars_are_not_measured_by_their_box() {
    let (mut l, id) = page((90.0, 10.0, 40.0, 10.0), rectangle(Rgba::TRANSPARENT, 0.0));
    assert!(l.element(id).and_then(|e| element_off_page(&l, e)).is_some());
    if let Some(e) = l.element_mut(id) {
        e.visible = false;
    }
    assert_eq!(l.element(id).and_then(|e| element_off_page(&l, e)), None, "hidden: an export doesn't draw it");
    // Their ink is measured instead (`text_losses`).
    assert_eq!(off((90.0, 10.0, 40.0, 10.0), ElementKind::text("Title", 12.0, Rgba::rgb(0, 0, 0), false)), None);
    assert_eq!(off((90.0, 10.0, 40.0, 10.0), ElementKind::scale_bar(0)), None);
    // Their background is drawn in their box, though, and measured by it.
    for kind in [ElementKind::text("Title", 12.0, Rgba::rgb(0, 0, 0), false), ElementKind::scale_bar(0)] {
        let (mut l, id) = page((90.0, 10.0, 40.0, 10.0), kind);
        if let Some(e) = l.element_mut(id) {
            e.background = Some(Background::filled(Rgba::rgb(255, 255, 255)));
        }
        let o = l.element(id).and_then(|e| element_off_page(&l, e)).unwrap();
        assert!((o.past[2] - 30.0).abs() < 1e-9, "{:?}", o.past);
    }
    // Not finite: no box to measure.
    assert_eq!(off((f64::NAN, 10.0, 40.0, 10.0), rectangle(Rgba::TRANSPARENT, 0.0)), None);
}

#[test]
fn the_counted_notice_names_up_to_ten() {
    assert_eq!(elements_off_page_notice(&[]), None);
    let mut l = Layout::new("Page", 100.0, 80.0);
    for i in 0..12 {
        l.add(format!("Box {i}"), (95.0, 10.0, 20.0, 5.0), rectangle(Rgba::TRANSPARENT, 0.0));
    }
    l.add("Inside", (10.0, 10.0, 20.0, 5.0), rectangle(Rgba::TRANSPARENT, 0.0));
    let off = elements_off_page(&l);
    assert_eq!(off.len(), 12);
    let note = elements_off_page_notice(&off).unwrap();
    assert!(
        note.starts_with("12 layout elements run past the page's edge, so an export cuts them there or leaves them out: \"Box 0\" ("),
        "{note}"
    );
    assert!(note.contains("\"Box 9\" (") && !note.contains("\"Box 10\" (") && note.contains(" and 2 more;"), "{note}");
    let one = elements_off_page_notice(&off[..1]).unwrap();
    assert!(
        one.starts_with("1 layout element runs past") && one.ends_with("move it inside the page, make it smaller or make the page larger"),
        "{one}"
    );
}

#[test]
fn a_length_is_given_to_a_tenth_and_never_as_nothing() {
    assert_eq!(losses::mm(40.2), "40.2");
    assert_eq!(losses::mm(40.0), "40");
    assert_eq!(losses::mm(40.21), "40.3");
    assert_eq!(losses::mm(0.02), "0.1");
}

#[test]
fn an_arrowheads_width_counts_across_its_line() {
    let arrow =
        |head| ElementKind::Line { color: Rgba::rgb(0, 0, 0), width: 1.0, dir: LineDir::Horizontal, head, dash: None, points: Vec::new() };
    // 1 mm below the bottom edge: a plain 1 pt stroke reaches 0.18 mm, inside.
    assert_eq!(off((10.0, 78.0, 50.0, 2.0), arrow(LineHead::None)), None);
    // A head is (6 + 2.5) pt long and 0.45 of that either side: 1.35 mm past the line's middle.
    let o = off((10.0, 78.0, 50.0, 2.0), arrow(LineHead::End)).unwrap();
    let half = 8.5 * 25.4 / 72.0 * 0.45;
    assert!((o.past[3] - (half - 1.0)).abs() < 1e-9, "{:?}", o.past);
    assert_eq!(o.past[2], 0.0, "its tip is the line's end");
    // On a 2 mm line along the bottom edge a head is no longer than 40% of it (0.4 mm each), so
    // its width is the stroke's (1 pt) at least.
    let o = off((10.0, 79.5, 2.0, 1.0), arrow(LineHead::Both)).unwrap();
    assert!((o.past[3] - 25.4 / 72.0).abs() < 1e-9, "{:?}", o.past);
}

/// A text turned by `deg` in box `at`, its background `b`.
fn turned_text(at: (f64, f64, f64, f64), deg: f64, b: Background) -> Option<OffPage> {
    let (mut l, id) = page(at, ElementKind::text("Title", 12.0, Rgba::rgb(0, 0, 0), false));
    if let Some(e) = l.element_mut(id) {
        if let ElementKind::Text { rotation, .. } = &mut e.kind {
            *rotation = deg;
        }
        e.background = Some(b);
    }
    l.element(id).and_then(|e| element_off_page(&l, e))
}

#[test]
fn a_turned_texts_background_is_measured_turned_and_one_that_draws_nothing_is_not() {
    let white = Background::filled(Rgba::rgb(255, 255, 255));
    // 20 wide and 40 tall, 5 mm in from the left edge: turned a quarter, it is 40 wide about its
    // centre at 15, so it runs 5 mm past.
    assert_eq!(turned_text((5.0, 20.0, 20.0, 40.0), 0.0, white), None);
    let o = turned_text((5.0, 20.0, 20.0, 40.0), 90.0, white).unwrap();
    assert!((o.past[0] - 5.0).abs() < 1e-9 && o.past[1] == 0.0 && o.past[3] == 0.0, "{:?}", o.past);
    // 10 wide and 40 tall, 5 mm past the right edge; turned a quarter it lies across the page's
    // edge 20 mm past it.
    let o = turned_text((95.0, 10.0, 10.0, 40.0), -90.0, white).unwrap();
    assert!((o.past[2] - 20.0).abs() < 1e-9, "{:?}", o.past);
    // A round background turned an eighth reaches as far as unturned; a square one further.
    let round = Background { radius: 10.0, ..white };
    let o = turned_text((85.0, 10.0, 20.0, 20.0), 45.0, round).unwrap();
    assert!((o.past[2] - 5.0).abs() < 1e-9, "{:?}", o.past);
    let o = turned_text((85.0, 10.0, 20.0, 20.0), 45.0, white).unwrap();
    assert!((o.past[2] - (95.0 + 200f64.sqrt() - 100.0)).abs() < 1e-9, "{:?}", o.past);
    // Neither fill nor outline shows: nothing is drawn, nothing is said.
    let clear = Background { fill: Rgba::TRANSPARENT, width: 2.0, outline: Rgba::TRANSPARENT, ..white };
    assert_eq!(turned_text((95.0, 10.0, 10.0, 40.0), 0.0, clear), None);
    // An outline alone shows.
    let ring = Background { fill: Rgba::TRANSPARENT, width: 2.0, outline: Rgba::rgb(0, 0, 0), ..white };
    assert!(turned_text((95.0, 10.0, 10.0, 40.0), 0.0, ring).is_some());
}

#[test]
fn a_slanted_lines_stroke_reaches_past_its_ends_turned_with_it() {
    // A 1 pt line at 45° from 0.15 mm in: its butt corners reach 0.18 × 0.71 = 0.125 mm left of
    // its end, on the page.
    assert_eq!(off((0.15, 10.0, 20.0, 20.0), line(1.0, LineDir::Falling)), None);
    // A shallow 4 pt one 0.1 mm in reaches 1/50 of its half width sideways, but nearly all of it
    // up and down.
    assert_eq!(off((0.1, 10.0, 50.0, 1.0), line(4.0, LineDir::Rising)), None);
    let half = 2.0 * 25.4 / 72.0;
    let len = (50.0f64 * 50.0 + 1.0).sqrt();
    let o = off((10.0, 0.1, 50.0, 1.0), line(4.0, LineDir::Rising)).unwrap();
    assert!((o.past[1] - (half * 50.0 / len - 0.1)).abs() < 1e-9, "{:?}", o.past);
}

/// A slanted line with a head at one end reaches past that end by the head, and past its headless
/// end only by half its stroke (#3706).
#[test]
fn a_slanted_lines_headless_end_reaches_only_its_stroke() {
    let arrow =
        |head| ElementKind::Line { color: Rgba::rgb(0, 0, 0), width: 1.0, dir: LineDir::Falling, head, dash: None, points: Vec::new() };
    // At 45° from 0.15 mm in: its start's butt corners stay on the page, with the head at the far
    // end (a box grown by the head at both ends put it 0.8 mm past the left edge). A head at the
    // start stays on it too: its wings sit 3 mm along the line, 0.95 mm across it.
    assert_eq!(off((0.15, 10.0, 20.0, 20.0), arrow(LineHead::End)), None);
    assert_eq!(off((0.15, 10.0, 20.0, 20.0), arrow(LineHead::Start)), None);
    // A near-upright line 0.3 mm in: its head reaches sideways at its base, at either end, past
    // the edge its stroke alone stays inside.
    for head in [LineHead::Start, LineHead::End] {
        let o = off((0.3, 10.0, 0.5, 20.0), arrow(head)).unwrap();
        assert!(o.past[0] > 0.5, "{head:?}: {:?}", o.past);
    }
    assert_eq!(off((0.3, 10.0, 0.5, 20.0), arrow(LineHead::None)), None);
}

/// A shape or line that draws nothing that shows has no ink to leave the page; one whose outline
/// shows still does (#3706).
#[test]
fn an_invisible_shape_or_line_past_the_edge_is_not_said() {
    let clear = |outline, width| ElementKind::Rectangle { fill: Rgba::TRANSPARENT, outline, width, radius: 0.0, dash: None };
    assert_eq!(off((-5.0, 10.0, 20.0, 20.0), clear(Rgba::TRANSPARENT, 2.0)), None);
    assert_eq!(off((-5.0, 10.0, 20.0, 20.0), clear(Rgba::rgb(0, 0, 0), 0.0)), None);
    let ellipse = ElementKind::Ellipse { fill: Rgba::TRANSPARENT, outline: Rgba::TRANSPARENT, width: 2.0, dash: None };
    assert_eq!(off((-5.0, 10.0, 20.0, 20.0), ellipse), None);
    let see_through = ElementKind::Line {
        color: Rgba::TRANSPARENT,
        width: 2.0,
        dir: LineDir::Horizontal,
        head: LineHead::None,
        dash: None,
        points: Vec::new(),
    };
    assert_eq!(off((-5.0, 10.0, 20.0, 2.0), see_through), None);
    assert!(off((-5.0, 10.0, 20.0, 20.0), clear(Rgba::rgb(0, 0, 0), 2.0)).is_some(), "an outline shows");
    assert!(off((-5.0, 10.0, 20.0, 2.0), line(2.0, LineDir::Horizontal)).is_some(), "a line shows");
}

#[test]
fn a_neatline_the_pages_own_box_is_not_said() {
    // Its outline, centred on the page's edge, is cut there on purpose.
    assert_eq!(off((0.0, 0.0, 100.0, 80.0), rectangle(Rgba::rgb(0, 0, 0), 2.0)), None);
    // A shape the page's size elsewhere, or a smaller one on the edge, is said.
    assert!(off((1.0, 0.0, 100.0, 80.0), rectangle(Rgba::rgb(0, 0, 0), 2.0)).is_some());
    assert!(off((0.0, 0.0, 50.0, 80.0), rectangle(Rgba::rgb(0, 0, 0), 2.0)).is_some());
}

#[test]
fn texts_off_the_page_are_said_once_counted_and_one_as_before() {
    let loss = |id: u32, off_page: bool| TextLoss {
        flow: None,
        id,
        name: format!("Label {id}"),
        left_out: 0,
        at_least: false,
        below_box: false,
        past_limit: false,
        off_page,
        unit_label: None,
    };
    assert_eq!(texts_off_page_notice(&[loss(1, false)]), None);
    // One text reads as it always has (#4013).
    assert_eq!(texts_off_page_notice(&[loss(1, true), loss(2, false)]), off_page_notice(&loss(1, true)));
    let many: Vec<TextLoss> = (0..12).map(|i| loss(i, true)).collect();
    let note = texts_off_page_notice(&many).unwrap();
    assert!(note.starts_with("12 texts run off the page, so part of each isn't drawn: \"Label 0\" (0), "), "{note}");
    assert!(note.contains("\"Label 9\" (9) and 2 more;") && !note.contains("\"Label 10\""), "{note}");
}

#[test]
fn scale_bars_off_the_page_name_ten_and_count_the_rest() {
    let bar = |id: u32| TextLoss {
        flow: None,
        id,
        name: format!("Bar {id}"),
        left_out: 0,
        at_least: false,
        below_box: false,
        past_limit: false,
        off_page: true,
        unit_label: None,
    };
    let many: Vec<TextLoss> = (0..12).map(bar).collect();
    let notes = scale_bar_fit_notices(&many);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("12 scale bars (\"Bar 0\", "), "{notes:?}");
    assert!(notes[0].contains("\"Bar 9\" and 2 more)") && !notes[0].contains("\"Bar 10\""), "{notes:?}");
    // One bar reads as it always has.
    assert_eq!(
        scale_bar_fit_notices(&many[..1]),
        vec!["Scale bar \"Bar 0\": a label runs off the page; move it inside the page or reduce its text size".to_string()]
    );
}
