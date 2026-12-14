use super::*;

fn sizes(heads: ArrowHeads, half: ArrowHalf) -> Sizes {
    Sizes { start_width: 4.0, width: 4.0, head_length: 10.0, head_thickness: 8.0, heads, half, offset: 0.0 }
}

/// The arrows [`arrows`] gives along `run` near `near` (`reach` round it), at most `room`, and
/// whether one was left out past it.
fn placed(run: &[P], a: &LineArrow, s: &Sizes, near: &Extent, reach: f64, room: usize) -> (Vec<Vec<P>>, bool) {
    let w = Window { near: *near, but: None, reach, pad: 0.0, filled: true };
    let mut budget = Budget { arrows: room, ..Budget::full() };
    let mut out = Vec::new();
    arrows(run, a, s, &w, &mut budget, &mut |poly| out.push(poly));
    (out, budget.capped)
}

fn close(a: &[P], b: &[P]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| (p.0 - q.0).abs() < 1e-9 && (p.1 - q.1).abs() < 1e-9)
}

/// QGIS's straight arrow, point for point: the right half first (y down, so +y), the tip, the
/// left half back.
#[test]
fn a_straight_arrow_is_qgis_s_shape() {
    let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
    let got = straight((0.0, 0.0), (100.0, 0.0), &s);
    let want = [(0.0, 2.0), (90.0, 2.0), (90.0, 8.0), (100.0, 0.0), (90.0, -8.0), (90.0, -2.0), (0.0, -2.0)];
    assert!(close(&got, &want), "{got:?}");
    // At its start, and at both ends.
    let got = straight((0.0, 0.0), (100.0, 0.0), &sizes(ArrowHeads::Start, ArrowHalf::Whole));
    let want = [(0.0, 0.0), (10.0, 8.0), (10.0, 2.0), (100.0, 2.0), (100.0, -2.0), (10.0, -2.0), (10.0, -8.0)];
    assert!(close(&got, &want), "{got:?}");
    let got = straight((0.0, 0.0), (100.0, 0.0), &sizes(ArrowHeads::Both, ArrowHalf::Whole));
    let want = [
        (0.0, 0.0),
        (10.0, 8.0),
        (10.0, 2.0),
        (90.0, 2.0),
        (90.0, 8.0),
        (100.0, 0.0),
        (90.0, -8.0),
        (90.0, -2.0),
        (10.0, -2.0),
        (10.0, -8.0),
    ];
    assert!(close(&got, &want), "{got:?}");
}

/// A half leaves the other side on the line; an offset shifts the arrow to the right of the
/// line's direction, as a stroke's offset does.
#[test]
fn halves_and_offsets_take_their_side() {
    let right = straight((0.0, 0.0), (100.0, 0.0), &sizes(ArrowHeads::End, ArrowHalf::Right));
    assert!(right.iter().all(|p| p.1 >= 0.0), "{right:?}");
    let left = straight((0.0, 0.0), (100.0, 0.0), &sizes(ArrowHeads::End, ArrowHalf::Left));
    assert!(left.iter().all(|p| p.1 <= 0.0), "{left:?}");
    let shifted = straight((0.0, 0.0), (100.0, 0.0), &Sizes { offset: 20.0, ..sizes(ArrowHeads::End, ArrowHalf::Whole) });
    assert!(shifted.iter().all(|p| (12.0..=28.0).contains(&p.1)), "{shifted:?}");
}

/// A line shorter than its head is lengthened back from its tip to hold it, as QGIS does; two heads
/// round its middle.
#[test]
fn a_short_line_is_lengthened_to_hold_its_heads() {
    let got = straight((0.0, 0.0), (4.0, 0.0), &sizes(ArrowHeads::End, ArrowHalf::Whole));
    assert_eq!(got.iter().map(|p| p.0).fold(f64::INFINITY, f64::min), -6.0);
    assert_eq!(got.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max), 4.0);
    let both = straight((0.0, 0.0), (4.0, 0.0), &sizes(ArrowHeads::Both, ArrowHalf::Whole));
    let xs: Vec<f64> = both.iter().map(|p| p.0).collect();
    assert!((xs.iter().copied().fold(f64::INFINITY, f64::min) + 8.0).abs() < 1e-9, "{xs:?}");
    assert!((xs.iter().copied().fold(f64::NEG_INFINITY, f64::max) - 12.0).abs() < 1e-9, "{xs:?}");
    assert!(straight((1.0, 1.0), (1.0, 1.0), &sizes(ArrowHeads::End, ArrowHalf::Whole)).is_empty());
}

/// A curved arrow runs along the circle through its three points, within its head's thickness of
/// it, and starts and ends at the line's ends; three points in line make a straight one.
#[test]
fn a_curved_arrow_follows_its_circle() {
    let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
    let (po, pm, pd) = ((0.0, 100.0), (100.0, 0.0), (200.0, 100.0));
    let got = curved(po, pm, pd, &s);
    let ((cx, cy), r) = circle(po, pm, pd).unwrap();
    assert!(((cx - 100.0).abs() < 1e-9) && ((cy - 100.0).abs() < 1e-9) && ((r - 100.0).abs() < 1e-9));
    assert!(got.len() > 20, "flattened: {}", got.len());
    for p in &got {
        let d = (p.0 - cx).hypot(p.1 - cy);
        assert!((d - r).abs() <= 8.0 + 1e-6, "{p:?} is {d} from the centre");
    }
    // The tip at the line's end, and the arc over the top (y down: smaller y), as the line goes.
    assert!(got.iter().any(|p| (p.0 - 200.0).abs() < 1e-6 && (p.1 - 100.0).abs() < 1e-6));
    assert!(got.iter().any(|p| p.1 < 10.0));
    let in_line = curved((0.0, 0.0), (50.0, 0.0), (100.0, 0.0), &s);
    assert!(close(&in_line, &straight((0.0, 0.0), (100.0, 0.0), &s)));
}

/// Placed as QGIS places them: one per part, one per segment, curved one per two segments (a last
/// one left alone straight).
#[test]
fn arrows_are_placed_per_part_or_per_segment() {
    let zigzag: Vec<P> = (0..6).map(|i| (f64::from(i) * 50.0, if i % 2 == 0 { 0.0 } else { 40.0 })).collect();
    let all = Extent::new(-1e9, -1e9, 1e9, 1e9);
    let count = |curved: bool, per_segment: bool| {
        let a = LineArrow { curved, per_segment, ..LineArrow::default() };
        let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
        placed(&zigzag, &a, &s, &all, 0.0, MAX_ARROWS).0.len()
    };
    assert_eq!(count(false, false), 1);
    assert_eq!(count(true, false), 1);
    assert_eq!(count(false, true), 5);
    assert_eq!(count(true, true), 3);
    // Only those near: none of a line far off, and past the room it says so.
    let a = LineArrow { curved: false, ..LineArrow::default() };
    let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
    let far = Extent::new(1e6, 1e6, 1e6 + 10.0, 1e6 + 10.0);
    assert_eq!(placed(&zigzag, &a, &s, &far, 20.0, MAX_ARROWS), (Vec::new(), false));
    let (some, capped) = placed(&zigzag, &a, &s, &all, 0.0, 2);
    assert_eq!((some.len(), capped), (2, true));
}

/// Drawn: filled in the stroke's colour, with nothing past it; an arrow that shows nothing (no fill,
/// no outline) is skipped.
#[test]
fn an_arrow_is_filled_where_it_is() {
    let run = Run::new([(10.0, 50.0), (90.0, 50.0)]).unwrap();
    let a =
        LineArrow { curved: false, start_width: 10.0, end_width: 10.0, head_length: 20.0, head_thickness: 20.0, ..LineArrow::default() };
    let red = Rgba::rgb(200, 0, 0);
    let mut pm = Canvas::new(100, 100).unwrap();
    assert!(!draw(&mut pm, std::slice::from_ref(&run), &a, red, 0.0, 0.0, 1.0));
    let px = |pm: &Canvas, x: u32, y: u32| pm.pixmap().pixel(x, y).map(|c| (c.red(), c.alpha())).unwrap();
    assert_eq!(px(&pm, 30, 50), (200, 255), "the body");
    assert_eq!(px(&pm, 75, 42), (200, 255), "the head, wider than the body");
    assert_eq!(px(&pm, 30, 40).1, 0, "beside the body");
    assert_eq!(px(&pm, 95, 50).1, 0, "past the tip");
    let mut blank = Canvas::new(100, 100).unwrap();
    draw(&mut blank, std::slice::from_ref(&run), &a, Rgba::new(0, 0, 0, 0), 1.0, 0.0, 1.0);
    assert!(blank.pixmap().pixels().iter().all(|c| c.alpha() == 0));
}

/// An arrow seen close up, its far end millions of pixels off, still fills the image it crosses.
#[test]
fn an_arrow_far_past_the_image_still_draws_in_it() {
    let run = Run::new([(-5e6, 50.0), (5e6, 50.0)]).unwrap();
    let a = LineArrow { curved: false, start_width: 10.0, end_width: 10.0, ..LineArrow::default() };
    let mut pm = Canvas::new(100, 100).unwrap();
    draw(&mut pm, std::slice::from_ref(&run), &a, Rgba::rgb(0, 0, 200), 0.0, 0.0, 1.0);
    assert_eq!(pm.pixmap().pixel(50, 50).map(|c| c.alpha()), Some(255));
}

/// Its ink stays within the reach the map culls lines by (a straight arrow), and a curved one's
/// within its line's box grown by its bulge.
#[test]
fn its_ink_is_within_its_reach() {
    let pts = [(0.0, 0.0), (30.0, 20.0), (60.0, 0.0)];
    for curved in [false, true] {
        for heads in ArrowHeads::ALL {
            let a = LineArrow { curved, heads, outline: Some(Rgba::rgb(0, 0, 0)), ..LineArrow::default() };
            let e = ink(&pts, &a, 1.0, 3.0, 1.0).unwrap();
            let r = f64::from(reach(&a, 1.0, 3.0)) + if curved { bulge(&Extent::new(0.0, 0.0, 60.0, 20.0)) } else { 0.0 };
            assert!(e.min_x >= -r && e.min_y >= -r && e.max_x <= 60.0 + r && e.max_y <= 20.0 + r, "{curved} {heads:?}: {e:?} past {r}");
        }
    }
}

/// A curved arrow is only built where its arc meets the view, not wherever its circle does: three
/// vertices nearly in line make a huge circle, whose arc may stay far off.
#[test]
fn a_curve_is_placed_by_its_arc_not_its_circle() {
    let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
    let a = LineArrow { per_segment: false, ..LineArrow::default() };
    // A slight bend: its circle is over 100,000 px across, its arc within a pixel of the line.
    let run = [(0.0, 0.0), (100.0, 0.01), (200.0, 0.0)];
    let (c, r) = circle(run[0], run[1], run[2]).unwrap();
    assert!(r > 100_000.0, "{r}");
    let on_circle = Extent::new(c.0 - 10.0, c.1 - r - 10.0, c.0 + 10.0, c.1 - r + 10.0);
    let on_circle = if on_circle.intersects(&Extent::new(-1.0, -1.0, 201.0, 1.0)) {
        Extent::new(c.0 - 10.0, c.1 + r - 10.0, c.0 + 10.0, c.1 + r + 10.0)
    } else {
        on_circle
    };
    assert_eq!(placed(&run, &a, &s, &on_circle, 20.0, MAX_ARROWS), (Vec::new(), false), "far from its arc");
    let near = Extent::new(90.0, -5.0, 110.0, 5.0);
    assert_eq!(placed(&run, &a, &s, &near, 20.0, MAX_ARROWS).0.len(), 1);
    // Its box holds every point it is drawn through.
    let b = curved_box(run[0], run[1], run[2], &s);
    for p in curved(run[0], run[1], run[2], &s) {
        assert!(p.0 >= b.min_x - 9.0 && p.0 <= b.max_x + 9.0 && p.1 >= b.min_y - 9.0 && p.1 <= b.max_y + 9.0, "{p:?} {b:?}");
    }
    // A turn past half a circle reaches its far side.
    let (from, via, to) = ((0.0, 0.0), (50.0, -50.0), (10.0, 0.0));
    let b = curved_box(from, via, to, &s);
    for p in curved(from, via, to, &s) {
        assert!(p.0 >= b.min_x - 9.0 && p.0 <= b.max_x + 9.0 && p.1 >= b.min_y - 9.0 && p.1 <= b.max_y + 9.0, "{p:?} {b:?}");
    }
}

/// Vertices in line, one point twice, a line that comes back on itself, points that aren't
/// numbers and huge ones give an arrow or none, never a panic; in line, however far apart, is
/// straight.
#[test]
fn awkward_lines_give_an_arrow_or_none() {
    let s = sizes(ArrowHeads::Both, ArrowHalf::Whole);
    assert!(circle((0.0, 0.0), (1e6, 1e-3), (2e6, 0.0)).is_none(), "in line far apart");
    assert!(circle((0.0, 0.0), (0.0, 0.0), (5.0, 5.0)).is_none(), "one point twice");
    assert!(straight((3.0, 3.0), (3.0, 3.0), &s).is_empty());
    for line in [
        vec![(0.0, 0.0), (0.0, 0.0), (0.0, 0.0)],
        vec![(0.0, 0.0), (50.0, 0.0), (0.0, 0.0)],
        vec![(0.0, 0.0), (f64::NAN, 1.0), (50.0, 0.0)],
        vec![(0.0, 0.0), (1e15, 1e15), (-1e15, 1e15)],
        vec![(0.0, 0.0), (1e-9, 1e-9), (2e-9, 0.0)],
    ] {
        for (curved, per_segment) in [(true, true), (true, false), (false, true), (false, false)] {
            let a = LineArrow { curved, per_segment, ..LineArrow::default() };
            for poly in placed(&line, &a, &s, &Extent::new(-1e3, -1e3, 1e3, 1e3), 20.0, MAX_ARROWS).0 {
                assert!(poly.len() >= 3);
            }
            let mut pm = Canvas::new(40, 40).unwrap();
            if let Some(run) = Run::new(line.iter().copied()) {
                draw(&mut pm, std::slice::from_ref(&run), &a, Rgba::rgb(1, 2, 3), 1.0, 0.0, 1.0);
            }
        }
    }
}

/// A big arc's edge strays at most about a quarter of a pixel from its circle.
#[test]
fn a_big_arc_is_drawn_smooth() {
    let s = Sizes { start_width: 0.0, width: 0.0, head_length: 0.0, head_thickness: 0.0, ..sizes(ArrowHeads::End, ArrowHalf::Whole) };
    let (from, via, to) = ((0.0, 0.0), (20_000.0, -20_000.0), (40_000.0, 0.0));
    let (c, r) = circle(from, via, to).unwrap();
    let pts = curved(from, via, to, &s);
    for w in pts.windows(2) {
        let mid = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
        assert!(r - dist(mid, c) <= ARC_TOLERANCE + 1e-6, "{mid:?}");
    }
}

/// An arrow whose segment's box meets the image but which itself passes by it takes no room, so
/// one further on still shows; arrows along huge arcs stop at the points they may take, said as
/// left out, and each is drawn as built, none kept.
#[test]
fn arrows_past_the_image_take_no_room_and_huge_arcs_stop() {
    let a = LineArrow { curved: false, per_segment: true, ..LineArrow::default() };
    let s = sizes(ArrowHeads::End, ArrowHalf::Whole);
    let image = Extent::new(0.0, 0.0, 100.0, 100.0);
    // A diagonal by the image's corner, then one across it.
    let run = [(-500.0, 300.0), (300.0, -500.0), (400.0, -500.0), (50.0, 50.0)];
    let (polys, capped) = placed(&run, &a, &s, &image, 20.0, 1);
    assert!(!capped && polys.len() == 1, "{} {capped}", polys.len());
    assert!(polys[0].iter().any(|p| image.contains(Coord::new(p.0, p.1))), "the one across the image");

    // Half circles round the image, a million pixels across, again and again.
    let a = LineArrow { curved: true, per_segment: true, ..LineArrow::default() };
    let round: Vec<P> = (0..2_000).flat_map(|_| [(-1e6, 0.0), (0.0, -1e6), (1e6, 0.0)]).collect();
    let w = Window { near: image, but: None, reach: 20.0, pad: 0.0, filled: true };
    let mut budget = Budget::full();
    let (mut drawn, mut most) = (0, 0);
    arrows(&round, &a, &s, &w, &mut budget, &mut |poly| {
        drawn += 1;
        most = most.max(poly.len());
    });
    assert!(budget.capped, "left out past the points");
    assert!(drawn * most <= MAX_ARROW_POINTS && drawn > 0, "{drawn} × {most}");
}

/// An arrow only outlined, whose body holds the image but whose outline passes round it, takes no
/// room; filled, it does. A short line's arrow is reached by the cull though its head's corners
/// are further from both its vertices than its head is long or wide.
#[test]
fn an_outline_round_the_image_takes_no_room_and_a_heads_corner_is_reached() {
    let a = LineArrow { curved: false, per_segment: true, ..LineArrow::default() };
    let s = Sizes {
        start_width: 400.0,
        width: 400.0,
        head_length: 10.0,
        head_thickness: 200.0,
        heads: ArrowHeads::End,
        half: ArrowHalf::Whole,
        offset: 0.0,
    };
    let image = Extent::new(0.0, 0.0, 200.0, 20.0);
    let run = [(-1000.0, 10.0), (1000.0, 10.0)];
    let count = |filled: bool| {
        let w = Window { near: image, but: None, reach: 300.0, pad: 1.0, filled };
        let mut n = 0;
        arrows(&run, &a, &s, &w, &mut Budget::full(), &mut |_| n += 1);
        n
    };
    assert_eq!((count(false), count(true)), (0, 1));

    // A short line's arrow, lengthened to hold its head, reaches past both its vertices along
    // and across at once; every point of it is within the reach of one of them.
    let big = LineArrow { head_length: 100.0, head_thickness: 100.0, start_width: 0.0, end_width: 0.0, ..LineArrow::default() };
    let r = f64::from(reach(&big, 0.0, 0.0));
    for heads in [ArrowHeads::End, ArrowHeads::Start, ArrowHeads::Both] {
        let (from, to) = ((-130.0, 100.0), (-129.0, 101.0));
        let arrow = straight(from, to, &Sizes::of(&LineArrow { heads, ..big }, 0.0, 1.0));
        let furthest = arrow.iter().map(|&p| dist(p, from).min(dist(p, to))).fold(0.0, f64::max);
        assert!(furthest > 100.0 && furthest <= r, "{heads:?}: {furthest} > {r}");
    }
}

/// On a circle so big the tolerance is next to nothing of it, an arc still takes as many steps as
/// it needs: the most for a long one (not one chord across it), one for a short one.
#[test]
fn a_huge_circles_arcs_take_the_steps_they_need() {
    let arc = Spine::Arc { centre: (0.0, 0.0), radius: 1e16, start: 0.0, turn: 1.0, len: 1e16 };
    assert_eq!(arc.steps(0.0, 1e16, 0.0), MAX_ARC_POINTS);
    assert_eq!(arc.steps(0.0, 5.0, 0.0), 1);
    assert_eq!(arc.steps(5.0, 5.0, 0.0), 1);
}
