//! A point's label that fits nowhere at its size tries smaller ones (#3898): every place on one
//! line, then on two where it stacks, at each size before the next one down.

use super::*;

const SIZE: f32 = 12.0;
const LEAST: f32 = 6.0;
/// The three sizes tried below `SIZE`, `LEAST` last.
const SMALLER: [f32; 3] = [10.0, 8.0, LEAST];

/// A map with one town of size `SIZE` whose label shrinks down to `LEAST`.
fn shrinking(name: &str, stack: bool) -> (Map, u32) {
    let (mut m, id) = town(name);
    let c = class(&mut m, id);
    c.size = SIZE;
    c.min_size = Some(LEAST);
    c.stack = stack;
    (m, id)
}

/// The label a town named `text` at size `size` gets with the obstacles of `m`, unshrunk.
fn as_set(m: &Map, v: &View, id: u32, text: &str, size: f32) -> Option<PlacedLabel> {
    let mut m = m.clone();
    let layer = m.layer_mut(id).unwrap();
    layer.dataset.features.set_value(0, 0, Value::Text(text.into()));
    let c = &mut layer.labels.default;
    (c.size, c.min_size, c.stack) = (size, None, false);
    placed(&mut m, v, NAME)
}

/// What should show: the first size and line count that fits on its own.
fn expected(m: &Map, v: &View, id: u32, stack: bool) -> Option<(PlacedLabel, f32)> {
    std::iter::once(SIZE).chain(SMALLER).find_map(|size| {
        let texts = if stack { &[NAME, TWO][..] } else { &[NAME][..] };
        texts.iter().find_map(|t| as_set(m, v, id, t, size)).map(|l| (l, size))
    })
}

/// Asserts the town's label is the first size and line count that fits where `m` has it, and
/// returns it (none: it fits at none), with the size tried.
fn checked(m: &Map, v: &View, id: u32, stack: bool, what: &str) -> Option<(PlacedLabel, u32)> {
    let shown = placed(&mut m.clone(), v, NAME);
    match (expected(m, v, id, stack), shown) {
        (Some((want, size)), Some(got)) => {
            assert_eq!(got.text, want.text, "{what}");
            assert!((got.size - want.size).abs() < 0.01, "{what}: {} {}", got.size, want.size);
            assert!((got.x - want.x).abs() < 0.5 && (got.y - want.y).abs() < 0.5, "{what}: {got:?} {want:?}");
            Some((got, size as u32))
        }
        (None, None) => None,
        (want, got) => panic!("{what}: wanted {want:?}, got {got:?}"),
    }
}

/// Markers at many places round the town's label: whichever is in the way, the label that shows is
/// the first size and line count that fits there. Returns the forms that showed.
fn swept(stack: bool) -> std::collections::BTreeSet<(u32, bool)> {
    let v = view();
    let (free, id) = shrinking(NAME, stack);
    let here = placed(&mut free.clone(), &v, NAME).unwrap();
    let (w, h) = (text::label_width(&here), text::block_height(NAME, here.size));
    let mut seen = std::collections::BTreeSet::new();
    // From the label's middle to past its end.
    for step in 0..=16 {
        let dx = w * 0.75 * step as f32 / 16.0;
        for tall in [false, true] {
            let mut m = free.clone();
            obstacle(&mut m, at(&v, (here.x + dx, here.y)), 4.0);
            if tall {
                obstacle(&mut m, at(&v, (here.x, here.y - 1.4 * h)), 4.0);
            }
            if let Some((got, size)) = checked(&m, &v, id, stack, &format!("dx {dx}, tall {tall}")) {
                seen.insert((size, got.text.contains('\n')));
            }
        }
    }
    seen
}

fn sizes(seen: &std::collections::BTreeSet<(u32, bool)>) -> Vec<u32> {
    seen.iter().map(|&(s, _)| s).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

#[test]
fn a_label_shrinks_to_the_first_size_that_fits() {
    let seen = swept(false);
    assert_eq!(sizes(&seen), [6, 8, 10, 12], "every size is reached: {seen:?}");
}

#[test]
fn at_each_size_one_line_comes_before_two() {
    let seen = swept(true);
    assert_eq!(sizes(&seen), [6, 8, 10, 12], "every size is reached: {seen:?}");
    assert!(seen.contains(&(12, true)), "two lines before smaller: {seen:?}");
    assert!(seen.iter().any(|&(s, two)| s < 12 && !two), "{seen:?}");
}

/// A label of size 20 shrinking to 8 (sizes 20, 16, 12 and 8), with places at x 100 and 300.
fn offered() -> Candidate {
    let mut l = label(NAME, 100.0, None, 0.0);
    (l.y, l.size) = (100.0, 20.0);
    Candidate {
        alternatives: vec![LabelPlace { way: Some(LabelPlacement::Center), ..LabelPlace::from((300.0, 100.0)) }],
        way: Some(LabelPlacement::Center),
        forms: Forms::new(false, 20.0, Some(8.0)),
        ..(l, 1.0, (1, 0, 0, 0)).into()
    }
}

/// A blocker whose left edge is `edge` points right of the place at `x` of the label at size `size`.
fn beyond(x: f32, size: f32, edge: f32) -> PlacedLabel {
    let half = text::measure(NAME, size, false) / 2.0;
    let own = text::measure("Blocker", 10.0, false) / 2.0;
    PlacedLabel { x: x + half + edge + own, y: 100.0, ..label("Blocker", x + half + edge + own, None, 0.0) }
}

/// With every place at a size taken, the next size is tried at all of them, the first place first.
#[test]
fn every_place_at_a_size_comes_before_the_next_size_down() {
    // The first place is taken at every size; the second only down to 16, which its blocker
    // reaches (and 12 clears).
    let width = |size: f32| text::measure(NAME, size, false);
    let blockers = vec![beyond(100.0, 8.0, -10.0), beyond(300.0, 16.0, -(width(16.0) - width(12.0)) / 4.0)];
    let p = place_labels(vec![offered()], blockers, 500.0, 200.0, false);
    let l = p.labels.get(2).expect("placed");
    assert_eq!((l.text.as_str(), l.x), (NAME, 300.0));
    assert!((l.size - 12.0).abs() < 0.01, "{}", l.size);
    // Form 2 (the third size) at its second place: 2 forms * 2 places + 1.
    assert_eq!(p.keys.first().map(|k| k.1.place), Some(5));
    // The same with nothing in the way: as built, at its own place.
    let p = place_labels(vec![offered()], Vec::new(), 500.0, 200.0, false);
    assert_eq!(p.labels.iter().map(|l| (l.size, l.x)).collect::<Vec<_>>(), [(20.0, 100.0)]);
}

/// A lock that took the third size at the second place replays that, and no other.
#[test]
fn a_lock_names_the_place_and_the_size_it_took() {
    let (mut m, id) = shrinking(NAME, false);
    class(&mut m, id).other_positions = true;
    let v = view();
    let own = placed(&mut m.clone(), &v, NAME).unwrap();
    m.label_display.locked = true;
    placed(&mut m, &v, NAME);
    // 9 places a size (its own and 8 round the point): form `form`, the second place round it.
    for (form, size) in [(1, 10.0), (2, 8.0), (3, 6.0)] {
        for (_, w) in m.label_lock.as_mut().unwrap() {
            w.place = form * 9 + 2;
        }
        let l = placed(&mut m, &v, NAME).unwrap();
        assert!((l.size - size).abs() < 0.01, "form {form}: {}", l.size);
        assert!(l.center_x() < own.center_x() - 10.0, "form {form}, to the left of its own place: {l:?} {own:?}");
    }
}

/// A lock that took the smallest size, replayed once an expression has lowered the label's size so
/// that this form is gone (7 down to 6 has one step; at 6 or 5 there is none): the place it took,
/// as built, not its own.
#[test]
fn a_lock_whose_form_is_gone_keeps_its_place_as_built() {
    let (mut m, id) = shrinking(NAME, false);
    class(&mut m, id).other_positions = true;
    class(&mut m, id).by.size = Some("12".into());
    let v = view();
    m.label_display.locked = true;
    placed(&mut m, &v, NAME);
    for (_, w) in m.label_lock.as_mut().unwrap() {
        w.place = 3 * 9 + 2;
    }
    let taken = placed(&mut m.clone(), &v, NAME).unwrap();
    assert!((taken.size - 6.0).abs() < 0.01, "the third step down: {}", taken.size);
    for size in ["7", "6", "5"] {
        class(&mut m, id).by.size = Some(size.into());
        let l = placed(&mut m, &v, NAME).unwrap();
        let wanted: f32 = size.parse().unwrap();
        assert!((l.size - wanted).abs() < 0.01, "size {size}, as built: {}", l.size);
        let mut own = m.clone();
        (own.label_display.locked, own.label_lock) = (false, None);
        let own = placed(&mut own, &v, NAME).unwrap();
        assert!(l.center_x() < own.center_x() - 10.0, "size {size}, round the point, left of its own place: {l:?} {own:?}");
    }
}

/// A lock names the place and the form a label took, a step down towards the minimum: an
/// expression that gives the label another size afterwards gets that form at the new size.
#[test]
fn a_lock_keeps_the_form_it_took_whatever_size_an_expression_gives_later() {
    let (mut m, id) = shrinking(NAME, false);
    class(&mut m, id).other_positions = true;
    class(&mut m, id).by.size = Some("12".into());
    let v = view();
    m.label_display.locked = true;
    placed(&mut m, &v, NAME);
    // 9 places a form (its own and 8 round the point): the first form below its size, at its own place.
    for (_, w) in m.label_lock.as_mut().unwrap() {
        w.place = 9;
    }
    // 12 down to 6 in three steps, 10 for the first; 15 down to 6 (0.8 of it), and 20 (0.767).
    for (size, wanted) in [("12", 10.0), ("15", 12.0), ("20", 20.0 * (1.0 - (1.0 - 6.0 / 20.0) / 3.0))] {
        class(&mut m, id).by.size = Some(size.into());
        let l = placed(&mut m, &v, NAME).unwrap();
        assert!((l.size - wanted).abs() < 0.01, "size {size}: {} instead of {wanted}", l.size);
        assert_eq!(l.text, NAME);
    }
}

#[test]
fn a_label_that_fits_keeps_its_size() {
    let (mut m, id) = shrinking(NAME, false);
    let v = view();
    let shrunk = placed(&mut m, &v, NAME).unwrap();
    class(&mut m, id).min_size = None;
    assert_eq!(Some(shrunk), placed(&mut m, &v, NAME));
}

#[test]
fn a_minimum_at_or_above_the_size_changes_nothing() {
    let v = view();
    for least in [SIZE, 20.0] {
        let (mut m, id) = shrinking(NAME, false);
        class(&mut m, id).min_size = Some(least);
        block_the_end(&mut m, &v, NAME);
        assert_eq!(placed(&mut m, &v, NAME), None, "{least}");
    }
}

#[test]
fn with_no_size_that_fits_it_is_unplaced_or_called_out_at_its_own() {
    let (mut m, id) = shrinking(NAME, false);
    let v = view();
    let here = placed(&mut m, &v, NAME).unwrap();
    obstacle(&mut m, at(&v, (here.x, here.y)), 200.0);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert_eq!(label_of(&r.labels, NAME), None);
    let unplaced = label_of(&r.unplaced, NAME).unwrap();
    assert_eq!((unplaced.size, unplaced.x, unplaced.y), (here.size, here.x, here.y));
    let (mut m, _) = shrinking(NAME, false);
    class(&mut m, id).callout = Some(200.0);
    obstacle(&mut m, at(&v, (here.x, here.y)), 80.0);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert!(l.collide.callout.is_some());
    assert_eq!(l.size, here.size);
}

#[test]
fn a_label_moved_by_hand_shown_over_others_or_square_to_a_line_is_not_shrunk() {
    let v = view();
    let (mut m, id) = shrinking(NAME, false);
    let end = right_end(&m, &v, NAME);
    let here = placed(&mut m, &v, NAME).unwrap();
    obstacle(&mut m, at(&v, end), 4.0);
    let layer = m.layer_mut(id).unwrap();
    let feature = layer.dataset.features.first().unwrap().id;
    let to = at(&v, (here.x, here.y));
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [to.x, to.y], line: None }];
    assert_eq!(placed(&mut m, &v, NAME).unwrap().size, here.size, "moved by hand");
    class(&mut m, id).moved.clear();
    class(&mut m, id).show_all = true;
    assert_eq!(placed(&mut m, &v, NAME).unwrap().size, here.size, "shown over the others");

    let (mut m, id) = shrinking(NAME, false);
    let mut d = Dataset::new("river", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    let below = |x: f32| at(&v, (x, 306.0));
    d.push(Some(Geometry::Line(vec![vec![below(200.0), below(600.0)]])), vec![Value::Null]);
    m.add_dataset(d);
    let c = class(&mut m, id);
    c.placement = LabelPlacement::Perpendicular;
    c.square_to = Some(rustgis_map::symbology::SquareTo { layer: "river".into(), within: 20.0, side: Default::default() });
    let square = placed(&mut m, &v, NAME).unwrap();
    let a = square.angle.expect("square to the line");
    let reach = text::label_width(&square) / 2.0 - 3.0;
    let far = if a.sin() > 0.0 { reach } else { -reach };
    obstacle(&mut m, at(&v, (square.center_x() + a.cos() * far, square.y + a.sin() * far)), 4.0);
    assert_eq!(placed(&mut m, &v, NAME), None);
}

#[test]
fn a_size_by_expression_shrinks_from_that_size() {
    let (mut m, id) = shrinking(NAME, false);
    class(&mut m, id).by.size = Some("20".into());
    class(&mut m, id).min_size = Some(8.0);
    let v = view();
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert!([16.0, 12.0, 8.0].iter().any(|s: &f32| (l.size - s).abs() < 0.01), "{}", l.size);
}

#[test]
fn the_minimum_scales_with_the_labels() {
    let v = view();
    let (mut m, id) = shrinking(NAME, false);
    let plain = placed(&mut m.clone(), &v, NAME).unwrap().size;
    // Closer in than the reference scale: sizes grow with the map.
    m.layer_mut(id).unwrap().reference_scale = Some(750_000.0);
    let full = placed(&mut m.clone(), &v, NAME).unwrap().size;
    assert!(full > plain * 1.5, "{full} {plain}");
    block_the_end(&mut m, &v, NAME);
    let l = placed(&mut m, &v, NAME).unwrap();
    assert!(SMALLER.iter().any(|s| (l.size - full * s / SIZE).abs() < 0.01), "{} {full}", l.size);
}

#[test]
fn a_locked_shrunk_label_comes_back_at_its_size() {
    for stack in [false, true] {
        let (mut m, _) = shrinking(NAME, stack);
        let v = view();
        let here = placed(&mut m, &v, NAME).unwrap();
        // Over the whole one-line label at its size and its two lines, clear of a small one.
        block_the_end(&mut m, &v, NAME);
        obstacle(&mut m, at(&v, (here.x, here.y - 1.4 * text::block_height(NAME, here.size))), 4.0);
        m.label_display.locked = true;
        let first = placed(&mut m, &v, NAME).unwrap();
        assert!(first.size < here.size, "stack {stack}: {first:?}");
        m.layers.retain(|l| l.name != "hospitals");
        let again = placed(&mut m, &v, NAME).unwrap();
        assert_eq!((again.text, again.size, again.x, again.y), (first.text, first.size, first.x, first.y));
    }
}

#[test]
fn turned_and_tilted_views_shrink_alike() {
    for (bearing, pitch) in [(30.0, 0.0), (0.0, 30.0)] {
        let flat = view();
        let v = View { camera: Camera { bearing, pitch, ..flat.camera }, ..flat };
        for stack in [false, true] {
            let (mut m, id) = shrinking(NAME, stack);
            let full = placed(&mut m.clone(), &v, NAME).unwrap().size;
            block_the_end(&mut m, &v, NAME);
            let (l, _) = checked(&m, &v, id, stack, &format!("bearing {bearing}, pitch {pitch}, stack {stack}")).expect("fits smaller");
            assert!(l.size < full || l.text != NAME, "bearing {bearing}, pitch {pitch}: {l:?}");
        }
    }
}

/// The search stops at the forms a label has, while a lock's numbers count by the full run.
#[test]
fn a_label_tries_only_the_sizes_it_has_below_its_own() {
    // 12 to 6: three sizes below; 7 to 6: one; 6 to 6 and 5 to 6: none. On one line or two.
    for (size, below) in [(12.0, 3), (7.0, 1), (6.5, 1), (6.0, 0), (5.0, 0)] {
        for two in [false, true] {
            let forms = Forms::new(two, size, Some(6.0));
            let lines = 1 + usize::from(two);
            assert_eq!(forms.available(), (1 + below) * lines, "size {size}, two {two}");
            assert_eq!((0..forms.count()).filter(|&i| forms.get(i).is_some()).count(), forms.available(), "size {size}, two {two}");
            // A lock's numbers count by the run of four sizes however small the label is.
            assert_eq!(forms.count(), 4 * lines, "size {size}, two {two}");
        }
    }
    assert_eq!((Forms::new(true, 12.0, None).count(), Forms::new(true, 12.0, None).available()), (2, 2));
    assert_eq!(Forms::default().available(), 1);
}

/// A label of size 20 that stacks and shrinks to 8 (8 forms: one line then two at 20, 16, 12 and
/// 8), its own place at x 700 and another at x 100 that `fits` says which forms fit.
fn masked(fits: u8) -> Candidate {
    let mut l = label(NAME, 700.0, None, 0.0);
    (l.y, l.size) = (100.0, 20.0);
    Candidate {
        alternatives: vec![LabelPlace { way: Some(LabelPlacement::Center), fits, ..LabelPlace::from((100.0, 100.0)) }],
        way: Some(LabelPlacement::Center),
        forms: Forms::new(true, 20.0, Some(8.0)),
        ..(l, 1.0, (1, 0, 0, 0)).into()
    }
}

/// A label that covers the place at x 700 at every size and not the one at 100.
fn covering() -> PlacedLabel {
    PlacedLabel { size: 90.0, ..label("Blocker", 700.0, None, 0.0) }
}

/// A place is tried only in the forms its `fits` names, however free it is in the others (#3898).
#[test]
fn a_place_is_tried_only_in_the_forms_that_fit_it() {
    // Form 3: on two lines at 16 (the second size down).
    let p = place_labels(vec![masked(0b1000)], vec![PlacedLabel { y: 100.0, ..covering() }], 900.0, 200.0, false);
    let l = p.labels.get(1).expect("placed");
    assert_eq!((l.text.as_str(), l.x), (TWO, 100.0));
    assert!((l.size - 16.0).abs() < 0.01, "{}", l.size);
    // Form 3's number: 3 forms of 2 places before it, then the second place.
    assert_eq!(p.keys.first().map(|k| k.1.place), Some(7));
    // Two lines at every size: never one line at a smaller one.
    let p = place_labels(vec![masked(0b1010_1010)], vec![PlacedLabel { y: 100.0, ..covering() }], 900.0, 200.0, false);
    let l = p.labels.get(1).expect("placed");
    assert_eq!((l.text.as_str(), l.x), (TWO, 100.0));
    assert!((l.size - 20.0).abs() < 0.01, "{}", l.size);
    // A place no form fits is never one: the label is unplaced, not put there.
    let p = place_labels(vec![masked(0)], vec![PlacedLabel { y: 100.0, ..covering() }], 900.0, 200.0, false);
    assert_eq!(p.labels.len(), 1, "the blocker alone");
}

/// A tilted view that leaves a label no place in sight for it as built keeps the first that fits
/// another form (form 2: one line at the first size down), and tries it there.
#[test]
fn a_tilted_view_keeps_a_place_only_a_smaller_size_fits() {
    let mut c = masked(0b0100);
    c.label.x = 100.0;
    c.alternatives.first_mut().unwrap().x = 300.0;
    let c = tilt_candidate(c, &|x, y| (x > 200.0).then_some((x, y))).expect("not dropped");
    assert_eq!(c.fits, 0b0100);
    let p = place_labels(vec![c], Vec::new(), 600.0, 200.0, false);
    let l = p.labels.first().expect("placed");
    assert_eq!(l.text, NAME);
    assert!((l.size - 16.0).abs() < 0.01 && (l.x - 300.0).abs() < 0.01, "{} {}", l.size, l.x);
}
