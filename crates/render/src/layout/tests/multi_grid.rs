//! Several grids on one map frame (#4019).

use super::*;

/// A 100 × 100 mm page with a 50 mm frame drawing `grids`, at ten pixels a millimetre.
fn page(grids: &[serde_json::Value]) -> Pixmap {
    let mut l = Layout::new("L", 100.0, 100.0);
    let mut kind = serde_json::json!({"MapFrame": {"map": "m", "center": Coord::new(0.0, 0.0), "scale": 1e8, "border_width": 0}});
    if let Some((first, rest)) = grids.split_first() {
        kind["MapFrame"]["grid"] = first.clone();
        kind["MapFrame"]["grids"] = serde_json::Value::from(rest.to_vec());
    }
    l.add("Frame", (25.0, 25.0, 50.0, 50.0), serde_json::from_value(kind).unwrap());
    render(&l, &mut [Map::new("m")], 254.0, &PageInfo::default()).unwrap()
}

fn grid(step: f64, color: [u8; 4], position: &str) -> serde_json::Value {
    let edges = serde_json::json!({"top": true, "bottom": true, "left": true, "right": true});
    serde_json::json!({"step": step, "color": color, "edges": edges, "label_position": position})
}

const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn every_grid_draws_its_lines() {
    let one = page(&[grid(20.0, [255, 0, 0, 255], "inside")]);
    let two = page(&[grid(20.0, [255, 0, 0, 255], "inside"), grid(7.0, [0, 0, 255, 255], "inside")]);
    let blue = |pm: &Pixmap| pm.pixels().iter().filter(|p| p.blue() > 200 && p.red() < 80 && p.green() < 80).count();
    assert_eq!(blue(&one), 0);
    assert!(blue(&two) > 100);
}

/// Where a later grid's label would touch an earlier one's it is left out: the same grid twice
/// draws each label once, inside the frame and outside it.
#[test]
fn a_later_grids_label_gives_way_to_an_earlier_ones() {
    for position in ["inside", "outside"] {
        let g = grid(20.0, CLEAR, position);
        let one = page(std::slice::from_ref(&g));
        let twice = page(&[g.clone(), g]);
        // Counted, so a failure says how many bytes differ rather than printing both pictures.
        let differ = one.data().iter().zip(twice.data()).filter(|(a, b)| a != b).count();
        assert_eq!((differ, one.data().len()), (0, twice.data().len()), "{position}");
    }
}

/// Inside and outside labels never meet, so a grid labelled outside keeps its own.
#[test]
fn an_outside_grid_keeps_its_labels_beside_an_inside_one() {
    let inside = grid(20.0, CLEAR, "inside");
    let one = page(std::slice::from_ref(&inside));
    let both = page(&[inside, grid(20.0, CLEAR, "outside")]);
    let off_frame = |pm: &Pixmap| (0..1000).filter(|&x| (0..250).any(|y| rgb(pm, x, y).0 < 90)).count();
    assert_eq!(off_frame(&one), 0);
    assert!(off_frame(&both) > 0);
}

/// One grid's wide halo never covers another's letters, whatever the order they are drawn in: every
/// halo goes before any letters (#4019). A frame as short as a few label heights makes a top label's
/// halo reach the bottom one.
#[test]
fn a_later_grids_halo_leaves_an_earlier_grids_letters() {
    let on = |edge: &str| {
        let mut e = serde_json::json!({"top": false, "bottom": false, "left": false, "right": false});
        e[edge] = true.into();
        e
    };
    let bottom = serde_json::json!({"step": 20.0, "color": CLEAR, "edges": on("bottom"), "label_position": "inside"});
    let mut top = serde_json::json!({"step": 20.0, "color": CLEAR, "edges": on("top"), "label_position": "inside"});
    top["halo"] = serde_json::json!({"on": true, "color": [255, 255, 255, 255], "width": 10.0});
    let wide = |grids: &[serde_json::Value]| {
        let mut l = Layout::new("L", 100.0, 40.0);
        let mut kind = serde_json::json!({"MapFrame": {"map": "m", "center": Coord::new(0.0, 0.0), "scale": 1e8, "border_width": 0}});
        kind["MapFrame"]["grid"] = grids[0].clone();
        kind["MapFrame"]["grids"] = serde_json::Value::from(grids[1..].to_vec());
        l.add("Frame", (10.0, 10.0, 80.0, 6.0), serde_json::from_value(kind).unwrap());
        render(&l, &mut [Map::new("m")], 254.0, &PageInfo::default()).unwrap()
    };
    // The bottom 25 pixels of the frame, where only the first grid's letters are (the top grid's
    // end well above them; fonts differ a little between machines, so the band is wide).
    let ink = |pm: &Pixmap| (100..900).map(|x| (135..160).filter(|&y| rgb(pm, x, y).0 < 90).count()).sum::<usize>();
    let alone = ink(&wide(std::slice::from_ref(&bottom)));
    assert!(alone > 0, "the bottom labels are drawn");
    // (Some pixels may differ where a letter blends with the halo drawn first; a halo drawn over
    // them leaves none.)
    let both = ink(&wide(&[bottom, top]));
    assert!(both * 4 >= alone * 3, "{both} of {alone} dark pixels are left");
}

/// An outside grid's wide halo goes under an earlier grid's letters inside the frame too, as an
/// inside grid's does: painted before the frame's picture, it reaches no letter near the edge it
/// hangs from (#4359).
#[test]
fn an_outside_grids_halo_leaves_an_earlier_grids_inside_letters() {
    let on_top = serde_json::json!({"top": true, "bottom": false, "left": false, "right": false});
    let inside = serde_json::json!({"step": 10.0, "color": CLEAR, "edges": on_top, "label_position": "inside"});
    let mut outside = serde_json::json!({"step": 10.0, "color": CLEAR, "edges": on_top, "label_position": "outside"});
    // The widest halo a grid takes (10 points), white: it reaches back over the frame's edge.
    outside["halo"] = serde_json::json!({"on": true, "color": [255, 255, 255, 255], "width": 10.0});
    let page = |grids: &[serde_json::Value]| {
        let mut l = Layout::new("L", 100.0, 100.0);
        let mut kind = serde_json::json!({"MapFrame": {"map": "m", "center": Coord::new(0.0, 0.0), "scale": 1e8, "border_width": 0}});
        kind["MapFrame"]["grid"] = grids[0].clone();
        kind["MapFrame"]["grids"] = serde_json::Value::from(grids[1..].to_vec());
        l.add("Frame", (25.0, 25.0, 50.0, 50.0), serde_json::from_value(kind).unwrap());
        render(&l, &mut [Map::new("m")], 254.0, &PageInfo::default()).unwrap()
    };
    let alone = page(std::slice::from_ref(&inside));
    let both = page(&[inside, outside]);
    // Ten pixels a millimetre at 254 dpi: the frame starts at 250, and its top labels run from just
    // under its edge to about 40 pixels in. Above its edge are the outside grid's labels.
    let dark = |pm: &Pixmap, (x0, x1): (u32, u32), (y0, y1): (u32, u32)| {
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| rgb(pm, x, y).0 < 90).count()
    };
    assert_eq!(dark(&alone, (250, 750), (0, 250)), 0, "no labels above the frame without the outside grid");
    assert!(dark(&both, (250, 750), (0, 250)) > 0, "the outside grid's labels are drawn above the frame");
    let band = |pm: &Pixmap| (250..300).flat_map(|y| (250..750).map(move |x| (x, y))).map(|(x, y)| rgb(pm, x, y)).collect::<Vec<_>>();
    let (before, after) = (band(&alone), band(&both));
    let ink = |px: &[(u8, u8, u8)]| px.iter().filter(|p| p.0 < 90).count();
    assert!(ink(&before) > 0, "the inside grid's labels are drawn");
    let differ = before.iter().zip(&after).filter(|(a, b)| a != b).count();
    assert_eq!(
        differ,
        0,
        "{differ} of {} pixels inside the frame differ: {} dark before, {} after",
        before.len(),
        ink(&before),
        ink(&after)
    );
}
