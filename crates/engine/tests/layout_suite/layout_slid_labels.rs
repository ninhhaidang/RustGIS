//! A label moved along its line on the map (#6173), on a page: beside the line at the same place on the ground and on
//! the same side of it, whatever the frame's scale and bearing, in a frame of the map and in one that follows a theme.

use super::*;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_map::Rgba;
use rustgis_map::symbology::{Renderer, Symbol};

const TEXT: [u8; 3] = [255, 0, 255];
const START: [u8; 3] = [0, 160, 0];
const BEND: [u8; 3] = [0, 0, 220];

/// Two legs of one length: a quarter of the way along is halfway from the start to the bend.
const LINE: [(f64, f64); 3] = [(10.0, 45.0), (10.03, 45.02), (10.06, 45.0)];
const DPI: f64 = 150.0;
/// The width and height of each frame, three across a Letter page.
const WIDE: f64 = 88.0;

fn add(s: &mut Session, name: &str, g: Geometry, [r, g_, b]: [u8; 3]) {
    let kind = if matches!(g, Geometry::Point(_)) { GeometryType::Point } else { GeometryType::Polyline };
    let mut ds = Dataset::new(name, kind, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(g), vec![Cell::Text("HHH".into())]);
    let map = s.map_mut();
    let id = map.add_dataset(ds);
    let colour = Rgba::rgb(r, g_, b);
    let look = Symbol { fill: colour, stroke: colour, stroke_width: 1.0, size: 4.0, ..Symbol::default_for(kind, 0) };
    map.layer_mut(id).unwrap().renderer = Renderer::Single(look);
}

fn show(s: &mut Session, name: &str, visible: bool) {
    s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap().visible = visible;
}

/// The middle of what is drawn in `colour`, or nearly (letters' edges are blended), in the frame from `x` mm to
/// `x + WIDE` mm, in points of the page.
fn middle(page: &tiny_skia::Pixmap, x: f64, colour: [u8; 3]) -> Option<(f64, f64)> {
    let k = DPI / 25.4;
    let (mut n, mut sum) = (0.0, (0.0, 0.0));
    for px in (x * k) as u32..((x + WIDE) * k) as u32 {
        for py in 0..page.height() {
            let near = |p: [u8; 3]| p.iter().zip(&colour).all(|(a, b)| a.abs_diff(*b) < 90);
            if page.pixel(px, py).is_some_and(|p| near([p.red(), p.green(), p.blue()])) {
                n += 1.0;
                sum = (sum.0 + f64::from(px), sum.1 + f64::from(py));
            }
        }
    }
    (n > 0.0).then_some((sum.0 / n * 72.0 / DPI, sum.1 / n * 72.0 / DPI))
}

#[test]
fn a_slid_label_keeps_its_place_and_side_on_a_page_and_in_a_themed_frame() {
    let mut wrong = Vec::new();
    for position in ["curved", "parallel"] {
        let mut s = crate::common::new_session(Project::default());
        let at = |i: usize| Coord::new(LINE[i].0, LINE[i].1);
        // One trail twice, its label on the left in one and on the right in the other.
        for side in ["left", "right"] {
            add(&mut s, side, Geometry::Line(vec![(0..3).map(at).collect()]), [150, 150, 150]);
            s.run("labels.field", &json!({"layer": side, "field": "name"})).unwrap();
            s.run("labels.placement", &json!({"layer": side, "position": position, "lineOffset": 6})).unwrap();
            let class = &mut s.map_mut().layers.iter_mut().find(|l| l.name == side).unwrap().labels.default;
            (class.color, class.halo, class.bold, class.size) = (Rgba::rgb(TEXT[0], TEXT[1], TEXT[2]), false, true, 8.0);
        }
        // Over the lines, to be seen whole.
        add(&mut s, "Start", Geometry::Point(at(0)), START);
        add(&mut s, "Bend", Geometry::Point(at(1)), BEND);
        s.run("map.zoomFull", &json!({})).unwrap();
        for side in ["left", "right"] {
            s.run("labels.move", &json!({"layer": side, "row": 0, "along": 0.25, "side": side})).unwrap();
        }
        for (theme, shown, hidden) in [("Rights", "right", "left"), ("Lefts", "left", "right")] {
            show(&mut s, shown, true);
            show(&mut s, hidden, false);
            s.run("map.theme.add", &json!({"name": theme})).unwrap();
        }
        // The map itself shows the left one, as it was left.
        s.run("layout.new", &json!({"name": "Sheet", "template": "blank"})).unwrap();
        let frames = [(None, 5.0, "left"), (Some("Rights"), 95.0, "right"), (Some("Lefts"), 185.0, "left")];
        let ids = frames.map(|(theme, x, _)| {
            let p = json!({"theme": theme, "x": x, "y": 10, "w": WIDE, "h": WIDE});
            s.run("layout.addFrame", &p).unwrap()["element"].as_u64().unwrap()
        });
        for (scale, bearing) in [(80_000, 0), (80_000, 35), (150_000, 140), (110_000, 250)] {
            for id in ids {
                let view = json!({"element": id, "center": [10.03, 45.01], "scale": scale, "bearing": bearing});
                s.run("layout.update", &view).unwrap();
            }
            let png = rustgis_engine::cmd::layout::layout_png(&mut s, 0, DPI, None).unwrap();
            let page = rustgis_render::decode_png(&png).unwrap();
            for (theme, x, side) in frames {
                let what = format!("{position}, 1:{scale}, turned {bearing}, theme {theme:?}");
                let found = [START, BEND, TEXT].map(|colour| middle(&page, x, colour));
                let [Some(start), Some(bend), Some(text)] = found else {
                    wrong.push(format!("{what}: not all drawn: {found:?}"));
                    continue;
                };
                let leg = (bend.0 - start.0, bend.1 - start.1);
                let long = leg.0.hypot(leg.1);
                let to = (text.0 - start.0, text.1 - start.1);
                let share = (to.0 * leg.0 + to.1 * leg.1) / (long * long);
                // How far left of the line it is, as the line runs (a page's y runs down).
                let left = (to.0 * leg.1 - to.1 * leg.0) / long;
                let off = if side == "left" { left } else { -left };
                // 6 points clear of the line, and half the text's height more.
                if (share - 0.5).abs() * long > 1.5 || !(6.0..14.0).contains(&off) {
                    wrong.push(format!("{what}: {share:.3} of the leg along, {left:.1} points left of it, wanted {side}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}
