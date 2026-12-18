//! What a placement did with each name, kept for the label report (#4883).

use super::*;
use rustgis_tiles::Collide;

use super::tests::label;

/// `n` names of layer 1 on one spot, feature `i` the `i`th.
fn crowd(n: usize) -> Vec<(PlacedLabel, f64, rustgis_map::LabelKey)> {
    (0..n).map(|i| (label(&format!("Name {i}"), 100.0, None, 0.0), 1e15 - i as f64, (1, i as u64, 0, 0))).collect()
}

#[test]
fn a_census_counts_every_name_left_out_past_what_view_unplaced_keeps() {
    // Nothing recorded, and View Unplaced's 2000 as ever, with no census open.
    let p = place_labels(crowd(2500), Vec::new(), 300.0, 120.0, false);
    assert_eq!((p.labels.len(), p.unplaced.len()), (1, 2000));
    assert!(!label_census::active());
    let (p, census) = label_census(|| place_labels(crowd(2500), Vec::new(), 300.0, 120.0, false));
    assert_eq!(p.unplaced.len(), 2000, "View Unplaced keeps its 2000-preview cap");
    assert_eq!((census.placed.len(), census.left_out.len()), (1, 2499));
    assert_eq!(census.placed[0].key, (1, 0, 0, 0), "the first by weight is the one placed");
    assert!(!census.placed[0].moved);
    assert_eq!(census.left_out[0].key.0, 1);
    assert_eq!(census.left_out[0].text, "Name 1");
    // Without View Unplaced, no preview PlacedLabels are built at all, while the census still counts all 2499.
    let (p, census) = label_census(|| place_labels_with_previews(crowd(2500), Vec::new(), Vec::new(), 300.0, 120.0, false, false));
    assert!(p.unplaced.is_empty(), "no previews built when show_unplaced is false");
    assert_eq!((census.placed.len(), census.left_out.len()), (1, 2499));
}

#[test]
fn a_census_counts_names_past_compaction_limit() {
    let mut d = rustgis_data::Dataset::new("p", GeometryType::Point, vec![rustgis_data::Field::new("name", rustgis_data::FieldType::Text)]);
    for i in 0..40_005 {
        d.push(Some(Geometry::Point(Coord::new(5.0, 3.0))), vec![rustgis_data::Value::Text(format!("f{i}"))]);
    }
    let mut m = Map::new("t");
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    let camera = rustgis_map::Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(5.0, 3.0)), 1200.0);
    m.camera = camera;
    let view = View { width: 1200.0, height: 800.0, pixels_per_point: 1.0, camera, sky: false };
    PEAK_CANDIDATES.set(0);
    let (frame, census) = label_census(|| render_offscreen(&mut m, &view).unwrap());
    assert_eq!(frame.labels.len(), 1);
    let peak = PEAK_CANDIDATES.get();
    assert!((40_000..=40_001).contains(&peak), "compaction still ran at peak {peak}");
    assert_eq!(census.placed.len() + census.left_out.len(), 40_005, "every candidate is counted past compaction");
}

#[test]
fn a_census_counts_the_names_past_the_labels_a_placement_reads() {
    let (p, census) = label_census(|| place_labels(crowd(MOST_HEADS + 100), Vec::new(), 300.0, 120.0, false));
    assert_eq!(p.labels.len(), 1);
    assert_eq!(census.placed.len() + census.left_out.len(), MOST_HEADS + 100, "each name is placed or left out");
    assert!(census.left_out.iter().any(|l| l.key.1 == (MOST_HEADS + 99) as u64), "the last, never placed, is counted");
}

#[test]
fn a_census_tells_the_names_a_callout_moved() {
    let at = |text: &str, collide: Collide| PlacedLabel {
        y: 50.0,
        collide: Collide { callout_anchor: Some([0.0, 10.0]), ..collide },
        ..label(text, 100.0, None, 0.0)
    };
    let cands = vec![
        (at("First", Collide::default()), 2.0, (1, 0, 0, 0)),
        (at("Second", Collide { text_padding: 12.0, callout_reach: 40.0, ..Default::default() }), 1.0, (1, 1, 0, 0)),
    ];
    let (_, census) = label_census(|| place_labels(cands, Vec::new(), 300.0, 120.0, false));
    let moved: Vec<(&str, bool)> = census.placed.iter().map(|p| (p.text.as_str(), p.moved)).collect();
    assert_eq!(moved, [("First", false), ("Second", true)]);
    assert!(census.left_out.is_empty());
}

#[test]
fn a_census_keeps_the_last_placement_and_the_names_of_layers() {
    let (_, census) = label_census(|| {
        place_labels(crowd(10), Vec::new(), 300.0, 120.0, false);
        // Graphics text (no layer) is placed and counted nowhere.
        let graphics = vec![(label("Graphic", 200.0, None, 0.0), 1.0, (u32::MAX, 1, 0, 0))];
        place_labels(graphics, Vec::new(), 300.0, 120.0, false)
    });
    assert_eq!((census.placed.len(), census.left_out.len()), (0, 0), "{census:?}");
}

#[test]
fn a_name_a_grid_covers_moves_from_placed_to_left_out() {
    let (_, census) = label_census(|| {
        let p = place_labels(crowd(1), Vec::new(), 300.0, 120.0, false);
        let mut layers = LabelLayers::of(&p, true);
        let (mut labels, mut unplaced) = (p.labels.clone(), p.unplaced.clone());
        let covering = label_boxes(&labels[0]).0;
        leave_out_labels_over(&mut labels, &mut unplaced, &mut layers, &covering);
        assert!(labels.is_empty());
    });
    assert_eq!((census.placed.len(), census.left_out.len()), (0, 1));
    assert_eq!(census.left_out[0].text, "Name 0");
}

#[test]
fn a_census_is_closed_when_the_drawing_panics() {
    let drawn = std::panic::catch_unwind(|| label_census(|| -> () { panic!("a drawing") }));
    assert!(drawn.is_err());
    assert!(!label_census::active());
}

#[test]
fn a_census_sees_only_its_own_thread() {
    let (_, census) = label_census(|| {
        std::thread::scope(|s| {
            #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
            s.spawn(|| place_labels(crowd(3), Vec::new(), 300.0, 120.0, false)).join().unwrap();
        });
    });
    assert!(census.placed.is_empty() && census.left_out.is_empty());
}
