//! Which labels a colorbar keeps when they don't all fit (#3501).

use super::*;

const PT: f64 = 16.0;

/// A colorbar of `scale` in a `w` by `h` element at one pixel per point of its own: the indices,
/// low to high, of the labels it draws among all of its labels, how many it has, and how many
/// spilled. Panics if two drawn labels stand closer than the plan's gap, or two of the bar's labels
/// have the same text, which would not tell them apart.
fn kept(scale: &ColorScale, ticks: usize, orientation: Orientation, reverse: bool, w: f32, h: f32) -> (Vec<usize>, usize, usize) {
    let bar = Bar { title: "", orientation, ticks, side: TickSide::End, reverse, comma: false, ink: INK, text_pt: PT, decimals: Some(2) };
    let plan = |w, h| colorbar_plan(Rect::from_xywh(0.0, 0.0, w, h).unwrap(), scale, &bar, 1.0);
    let mut all: Vec<String> = plan(3000.0, 3000.0).labels.into_iter().map(|l| l.0).collect();
    if reverse != (orientation == Orientation::Vertical) {
        all.reverse();
    }
    assert_eq!(all.iter().collect::<std::collections::BTreeSet<_>>().len(), all.len(), "a repeated label: {all:?}");
    let drawn = plan(w, h);
    let px = label_px(PT, 1.0);
    let spans: Vec<(f32, f32)> = drawn
        .labels
        .iter()
        .map(|(s, _, at, _)| {
            let (middle, extent) =
                if orientation == Orientation::Vertical { (at.1, px) } else { (at.0, text::measure(s, px / 1.33, false)) };
            (middle - extent / 2.0, middle + extent / 2.0)
        })
        .collect();
    assert!(spans.windows(2).all(|p| p[0].1 + GAP_PX <= p[1].0), "{w}x{h}: labels touch: {spans:?}");
    let mut indices: Vec<usize> = drawn.labels.iter().map(|l| all.iter().position(|s| *s == l.0).unwrap()).collect();
    indices.sort_unstable();
    (indices, all.len(), drawn.spilled)
}

/// Every set of labels kept over elements from narrow (or short) to roomy where nothing is said to
/// be cut off; each one holds both ends and is evenly spaced between them.
fn outcomes(scale: &ColorScale, ticks: usize, orientation: Orientation, reverse: bool) -> std::collections::BTreeSet<Vec<usize>> {
    let mut seen = std::collections::BTreeSet::new();
    for size in (20..900).step_by(2) {
        let (w, h) = if orientation == Orientation::Vertical { (300.0, size as f32) } else { (size as f32, 80.0) };
        let (indices, n, spilled) = kept(scale, ticks, orientation, reverse, w, h);
        if spilled > 0 || indices.is_empty() {
            continue;
        }
        assert_eq!((indices.first(), indices.last()), (Some(&0), Some(&(n - 1))), "{w}x{h}: the ends: {indices:?}");
        let step = indices[1] - indices[0];
        assert!(indices.windows(2).all(|p| p[1] - p[0] == step), "{w}x{h}: evenly spaced: {indices:?}");
        seen.insert(indices);
    }
    seen
}

fn ramp() -> ColorScale {
    let grey = Rgba::rgb(200, 200, 200);
    ColorScale::Ramp { lo: 415.82, hi: 569.18, colors: vec![grey, grey] }
}

fn sets(of: &[&[usize]]) -> std::collections::BTreeSet<Vec<usize>> {
    of.iter().map(|s| s.to_vec()).collect()
}

/// The case of the issue and its family: all five where they fit, then every second one, then
/// only the ends, never the ends' neighbours without the maximum.
#[test]
fn a_colorbar_keeps_its_ends_and_thins_the_rest_evenly() {
    let expected = sets(&[&[0, 1, 2, 3, 4], &[0, 2, 4], &[0, 4]]);
    for orientation in [Orientation::Horizontal, Orientation::Vertical] {
        for reverse in [false, true] {
            assert_eq!(outcomes(&ramp(), 5, orientation, reverse), expected, "{orientation:?}, reverse {reverse}");
        }
    }
}

/// Five gaps have no even step between all of them and the ends alone.
#[test]
fn a_colorbar_with_a_prime_number_of_gaps_keeps_all_or_its_ends() {
    for orientation in [Orientation::Horizontal, Orientation::Vertical] {
        assert_eq!(outcomes(&ramp(), 6, orientation, false), sets(&[&[0, 1, 2, 3, 4, 5], &[0, 5]]), "{orientation:?}");
    }
}

#[test]
fn a_classified_or_unique_colorbar_thins_its_labels_the_same_way() {
    let grey = Rgba::rgb(200, 200, 200);
    let steps = ColorScale::Steps { edges: vec![415.82, 420.0, 500.0, 501.0, 569.18], colors: vec![grey; 4] };
    let values = ColorScale::Values([415.82, 420.0, 500.0, 501.0, 569.18].map(|v| (v, grey)).to_vec());
    let expected = sets(&[&[0, 1, 2, 3, 4], &[0, 2, 4], &[0, 4]]);
    for scale in [&steps, &values] {
        for orientation in [Orientation::Horizontal, Orientation::Vertical] {
            assert_eq!(outcomes(scale, 5, orientation, false), expected, "{orientation:?}");
        }
    }
}

#[test]
fn a_colorbar_of_one_value_labels_it_once() {
    let grey = Rgba::rgb(200, 200, 200);
    let flat = ColorScale::Ramp { lo: 7.0, hi: 7.0, colors: vec![grey] };
    assert_eq!(kept(&flat, 5, Orientation::Horizontal, false, 300.0, 80.0), (vec![0], 1, 0));
}

/// Where even the first and last label would touch, only the one at the bar's start (left, or
/// top) is drawn, and the other end is said to be cut off.
#[test]
fn a_colorbar_whose_ends_would_touch_keeps_one_and_says_so() {
    // Twice the wider end label: both just fit, a label's width apart. Measured, as fonts differ.
    let end = |s: &str| text::measure(s, label_px(PT, 1.0) / 1.33, false);
    let narrow = 2.0 * end("415.82").max(end("569.18"));
    assert_eq!(kept(&ramp(), 5, Orientation::Horizontal, false, narrow, 80.0), (vec![0], 5, 1));
    assert_eq!(kept(&ramp(), 5, Orientation::Vertical, false, 300.0, 43.0), (vec![4], 5, 1));
}

/// A label that spills out of the element is counted though it would also touch its neighbour.
#[test]
fn a_colorbar_counts_a_label_that_spills_and_would_touch() {
    let grey = Rgba::rgb(200, 200, 200);
    let values = ColorScale::Values(vec![(1.0, grey), (1e12, grey)]);
    assert_eq!(kept(&values, 5, Orientation::Vertical, true, 80.0, 43.0), (vec![0], 2, 1));
}

/// The colour scale of a raster coloured at `stops`, its stretch from 0 to 1000.
fn stops_scale(stops: &[(f64, Rgba)], stepped: bool) -> ColorScale {
    use rustgis_map::raster::{RasterRenderer, RasterStops, Stretch};
    let stops = Some(RasterStops::new(stops.to_vec(), stepped).unwrap());
    let renderer = RasterRenderer::Stretch { band: 0, ramp: rustgis_map::Ramp::Viridis, invert: false, stops };
    let map = ramp_map(renderer, Stretch::Custom { min: 0.0, max: 1000.0, bands: None });
    rustgis_map::layout::color_scale(map.layers[0].raster.as_ref().unwrap()).unwrap()
}

/// Every stop is drawn at its own value (#4002), however close together they are: on a bar wide
/// enough to see them, none of a cluster is missing, and the end is in the last one's colour.
#[test]
fn a_colorbar_draws_every_stop_at_its_value() {
    let (black, white) = (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255));
    let cluster = [(0.0, black), (500.1, black), (500.2, black), (500.3, white), (500.4, black), (1000.0, black)];
    let end = [(0.0, black), (999.5, black), (1000.0, white)];
    for (stops, at) in [(&cluster[..], 0.5003), (&end[..], 1.0)] {
        for reverse in [false, true] {
            let scale = stops_scale(stops, false);
            let bar = Bar {
                title: "",
                orientation: Orientation::Horizontal,
                ticks: 5,
                side: TickSide::End,
                reverse,
                comma: false,
                ink: INK,
                text_pt: PT,
                decimals: None,
            };
            let r = Rect::from_xywh(0.0, 0.0, 30_000.0, 40.0).unwrap();
            let mut c = Canvas::new(30_000, 40).unwrap();
            colorbar(&mut c, r, &scale, &bar, 1.0);
            let (x, y, w, h) = colorbar_plan(r, &scale, &bar, 1.0).rect;
            let whites: Vec<u32> = (x as u32 + 2..(x + w) as u32 - 2)
                .filter(|px| c.pixmap().pixel(*px, (y + h / 2.0) as u32).is_some_and(|p| p.red() > 250))
                .collect();
            let middle = x + w * if reverse { 1.0 - at } else { at };
            assert!(!whites.is_empty() && whites.iter().all(|px| (*px as f32 - middle).abs() < 12.0), "{middle}: {whites:?}");
        }
    }
}

/// A raster's stops (#4002) are labelled at their own values, where they stand along the bar,
/// whatever the ticks asked for; where two would touch, the one left out is counted.
#[test]
fn a_colorbar_labels_stops_at_their_values() {
    let at = [(0.0, Rgba::rgb(0, 0, 0)), (10.0, Rgba::rgb(100, 0, 0)), (12.0, Rgba::rgb(0, 200, 0)), (40.0, Rgba::rgb(0, 0, 250))];
    let mixed = stops_scale(&at, false);
    assert_eq!(kept(&mixed, 5, Orientation::Horizontal, false, 1400.0, 80.0), (vec![0, 1, 2, 3], 4, 0));
    assert_eq!(kept(&mixed, 5, Orientation::Horizontal, false, 400.0, 80.0), (vec![0, 1, 3], 4, 1), "12 touches 10");
    assert_eq!(kept(&mixed, 5, Orientation::Horizontal, true, 400.0, 80.0), (vec![0, 2, 3], 4, 1), "from the start, now 40");
    assert_eq!(kept(&mixed, 5, Orientation::Vertical, false, 300.0, 43.0), (vec![3], 4, 3), "only one fits, the others are counted");
    // Stepped, a box each, as wide as the others, from its value up.
    let stepped = stops_scale(&at, true);
    assert_eq!(kept(&stepped, 5, Orientation::Horizontal, false, 400.0, 80.0), (vec![0, 1, 2, 3], 4, 0));
    let bar = Bar {
        title: "",
        orientation: Orientation::Horizontal,
        ticks: 5,
        side: TickSide::End,
        reverse: false,
        comma: false,
        ink: INK,
        text_pt: PT,
        decimals: None,
    };
    let plan = |scale: &ColorScale| colorbar_plan(Rect::from_xywh(0.0, 0.0, 2000.0, 80.0).unwrap(), scale, &bar, 1.0);
    let boxes = plan(&stepped);
    let edges = [0.0, 0.25, 0.5, 0.75];
    assert_eq!(boxes.blocks, std::array::from_fn::<_, 4, _>(|i| (edges[i], edges[i] + 0.25, at[i].1)));
    let (x, _, w, _) = boxes.rect;
    assert!(boxes.labels.iter().zip(edges).all(|(l, e)| (l.2.0 - x - w * e).abs() < 0.01), "each at its box's start");
    // The values as they are, not shortened to thousands or two decimals; a negative zero is 0.
    let own = stops_scale(&[(-0.0, at[0].1), (0.001, at[1].1), (12600.0, at[2].1)], true);
    assert_eq!(plan(&own).labels.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["0", "0.001", "12600"]);
}

/// A stop's label left out for touching another is said with the page's cut-off texts, with what
/// to do about it; a colorbar with room for all of them says nothing.
#[test]
fn a_stops_label_left_out_is_said() {
    use rustgis_map::raster::{RasterRenderer, RasterStops, Stretch};
    let stops = [0.0, 10.0, 12.0, 40.0].map(|v| (v, Rgba::rgb(200, 200, 200))).to_vec();
    let stops = Some(RasterStops::new(stops, false).unwrap());
    let renderer = RasterRenderer::Stretch { band: 0, ramp: rustgis_map::Ramp::Viridis, invert: false, stops };
    let map = ramp_map(renderer, Stretch::MinMax);
    for (width, said) in [(40.0, true), (250.0, false)] {
        let mut l = Layout::new("Page", 300.0, 200.0);
        let frame = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1_000_000}});
        let frame = l.add("Frame", (60.0, 60.0, 50.0, 25.0), serde_json::from_value(frame).unwrap());
        let bar = serde_json::json!({"Colorbar": {"frame": frame}});
        l.add("Colorbar", (5.0, 5.0, width, 15.0), serde_json::from_value(bar).unwrap());
        let clipped = clipped_text(&l, std::slice::from_ref(&map), 96.0, &PageInfo::default());
        let notice = clipped_text_notice(&l, &clipped);
        assert_eq!(notice.is_some(), said, "{width} mm: {notice:?}");
        assert!(notice.is_none_or(|n| n.contains("text size smaller")), "{width} mm");
    }
}
