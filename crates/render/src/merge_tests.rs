//! A layer drawn with its features merged (#882 piece 8d): neighbours of one class without the
//! outline between them, of two classes with it, and the features themselves still selected.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};

/// Degrees of longitude (or latitude, near the equator) for `px` pixels at 10 m a pixel.
fn deg(px: f64) -> f64 {
    px * 10.0 / 111_319.49
}

/// A square `px` pixels across with its lower left corner at (`x`, `y`) pixels from the centre.
fn square(x: f64, y: f64, px: f64) -> Geometry {
    let c = |a: f64, b: f64| Coord::new(deg(a), deg(b));
    Geometry::Polygon(vec![vec![vec![c(x, y), c(x + px, y), c(x + px, y + px), c(x, y + px), c(x, y)]]])
}

/// Two squares 40 px across meeting at the centre's column, of classes `a` and `b`, filled light
/// blue with a black outline 3 points wide.
pub(super) fn parcels(a: &str, b: &str, merged: bool) -> Map {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let fields = vec![Field::new("k", FieldType::Text), Field::new("n", FieldType::Text)];
    let mut d = Dataset::new("parcels", GeometryType::Polygon, fields);
    d.push(Some(square(-40.0, -20.0, 40.0)), vec![Value::Text(a.into()), Value::Text("west".into())]);
    d.push(Some(square(0.0, -20.0, 40.0)), vec![Value::Text(b.into()), Value::Text("east".into())]);
    let id = m.add_dataset(d);
    if let Some(l) = m.layer_mut(id) {
        let base = Symbol { fill: Rgba::rgb(150, 190, 230), stroke: Rgba::rgb(0, 0, 0), stroke_width: 3.0, ..l.symbol(0) };
        let all = vec![true; 2];
        let mut r = rustgis_map::Renderer::unique(&l.dataset, &all, "k", rustgis_map::Ramp::Ember, base).unwrap();
        r.map_symbols(|s| *s = Symbol { fill: base.fill, stroke: base.stroke, stroke_width: base.stroke_width, ..*s });
        l.renderer = r;
        l.merged = merged;
    }
    m
}

fn view() -> View {
    View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 10.0), sky: false }
}

/// The colour at `x` pixels right of the centre, on the centre's row.
fn at(r: &Rendered, x: i32) -> tiny_skia::PremultipliedColorU8 {
    r.pixmap.pixels()[(100 * 200 + 100 + x) as usize]
}

fn dark(c: tiny_skia::PremultipliedColorU8) -> bool {
    c.alpha() > 200 && c.red() < 80 && c.green() < 80 && c.blue() < 80
}

#[test]
fn neighbours_of_one_class_merge_without_the_outline_between_them() {
    let mut plain = parcels("a", "a", false);
    let r = render(&mut plain, &view()).unwrap();
    assert!(dark(at(&r, 0)), "unmerged, the shared edge is outlined: {:?}", at(&r, 0));
    let mut merged = parcels("a", "a", true);
    assert!(merged.layers[0].merges());
    let r = render(&mut merged, &view()).unwrap();
    let mid = at(&r, 0);
    assert!(!dark(mid) && mid.blue() > 200, "merged, the shared edge is filled: {mid:?}");
    // The outer edges keep their outline.
    assert!(dark(at(&r, -40)) && dark(at(&r, 39)), "{:?} {:?}", at(&r, -40), at(&r, 39));
    // Drawn again, as panning does, the merge kept with the layer draws the same.
    let again = render(&mut merged, &view()).unwrap();
    assert_eq!(again.pixmap.data(), r.pixmap.data());
    // Held in memory, it merges as set: nothing to say.
    let notes = approximations::take();
    assert!(!notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedMergedFeatures)), "{notes:?}");
}

#[test]
fn merged_features_keep_their_own_labels() {
    let mut m = parcels("a", "a", true);
    m.layers[0].labels.enabled = true;
    m.layers[0].labels.default.field = "n".into();
    let r = render(&mut m, &view()).unwrap();
    let mut texts: Vec<&str> = r.labels.iter().map(|l| l.text.as_str()).collect();
    texts.sort_unstable();
    assert_eq!(texts, ["east", "west"], "{:?}", r.unplaced.iter().map(|l| &l.text).collect::<Vec<_>>());
}

#[test]
fn an_edit_merges_again() {
    let mut m = parcels("a", "a", true);
    let before = render(&mut m, &view()).unwrap();
    // The east square moved 20 px up: the merge kept from before no longer fits.
    let l = &mut m.layers[0];
    l.dataset.features.set_geometry(1, Some(square(0.0, 0.0, 40.0)), &mut rustgis_data::ZmDrops::default());
    l.touch_geometry();
    let after = render(&mut m, &view()).unwrap();
    assert_ne!(after.pixmap.data(), before.pixmap.data());
    // 10 px below the centre, where the east square no longer reaches, the west square's
    // right edge is an outer edge now and outlined.
    let edge = after.pixmap.pixels()[(110 * 200 + 100) as usize];
    assert!(dark(edge), "{edge:?}");
}

#[test]
fn neighbours_of_two_classes_keep_the_outline_between_them() {
    let mut m = parcels("a", "b", true);
    let r = render(&mut m, &view()).unwrap();
    assert!(dark(at(&r, 0)), "{:?}", at(&r, 0));
}

#[test]
fn a_layer_styled_feature_by_feature_draws_its_features_unmerged() {
    let mut m = parcels("a", "a", true);
    m.layers[0].symbol_by.fill = Some("'#96bee6'".into());
    assert!(!m.layers[0].merges());
    approximations::take();
    let r = render(&mut m, &view()).unwrap();
    assert!(dark(at(&r, 0)), "{:?}", at(&r, 0));
    // The setting kept, not drawn: said.
    let notes = approximations::take();
    assert!(merged_said(&notes, "symbols by expression"), "{notes:?}");
}

fn merged_said(notes: &[rustgis_data::loss::Note], what: &str) -> bool {
    notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedMergedFeatures) && n.text.contains(what))
}

/// On the globe, and on its drape drawn flat while it moves, the features draw apart, said; the
/// flat map merges them and says nothing (`neighbours_of_one_class_merge_without_the_outline_between_them`).
#[test]
fn the_globe_draws_merged_features_apart_saying_so() {
    let mut m = parcels("a", "a", true);
    m.projection = rustgis_map::Projection::Globe;
    approximations::take();
    render(&mut m, &view()).unwrap();
    let notes = approximations::take();
    assert!(merged_said(&notes, "on the globe"), "{notes:?}");
    let patches = render_globe_drape(&mut m, &view(), &[Extent::new(-0.01, -0.01, 0.01, 0.01)], 256);
    assert!(!patches.is_empty());
    let notes = approximations::take();
    assert!(merged_said(&notes, "on the globe"), "the drape: {notes:?}");
    // The drape draws each square outlined: dark where they meet, in the patch's middle column.
    let p = &patches[0].pixmap;
    let (w, h) = (p.width() as usize, p.height() as usize);
    let mid = p.pixels()[(h / 2) * w + w / 2];
    assert!(dark(mid), "{mid:?}");
}

/// Extruded, or sized by Proportional Symbols: drawn apart, the setting kept, each reason said.
#[test]
fn a_layer_extruded_or_proportional_draws_apart_saying_why() {
    let mut m = parcels("a", "a", true);
    m.layers[0].extrusion = Some(rustgis_map::effects::Extrusion { height: 50.0, ..Default::default() });
    approximations::take();
    render(&mut m, &view()).unwrap();
    let notes = approximations::take();
    assert!(merged_said(&notes, "extruded"), "{notes:?}");
    let mut m = parcels("a", "a", true);
    let base = m.layers[0].symbol(0);
    m.layers[0].renderer = rustgis_map::Renderer::Proportional {
        field: "k".into(),
        base,
        min_size: 4.0,
        max_size: 20.0,
        min: 0.0,
        max: 1.0,
        legend_values: Vec::new(),
    };
    render(&mut m, &view()).unwrap();
    let notes = approximations::take();
    assert!(merged_said(&notes, "Proportional Symbols"), "{notes:?}");
}

/// More vertices than memory allows merging: drawn apart, outlined between the two, and said; under
/// the limit, merged and nothing said.
#[test]
fn a_layer_past_what_memory_allows_merging_draws_apart_saying_so() {
    for (at_most, apart) in [(9, true), (10, false)] {
        rustgis_map::merge::AT_MOST.with(|a| a.set(Some(at_most)));
        let mut m = parcels("a", "a", true);
        approximations::take();
        let r = render(&mut m, &view()).unwrap();
        rustgis_map::merge::AT_MOST.with(|a| a.set(None));
        let notes = approximations::take();
        assert_eq!(dark(at(&r, 0)), apart, "at most {at_most}: {:?}", at(&r, 0));
        assert_eq!(merged_said(&notes, "more vertices than memory allows"), apart, "at most {at_most}: {notes:?}");
    }
}

/// A layer set to merge that would draw from its display copy alone takes the projected copy a
/// merge is made from only where memory has room; one holding that copy anyway (its labels, no
/// display copy to be had) merges whatever the room.
#[test]
fn a_merge_takes_the_full_copy_only_where_memory_has_room_or_it_is_held_anyway() {
    use crate::merge_room_and_display as decide;
    // (merges here, display wanted, fits, display copy made) -> (display only, room)
    assert_eq!(decide(true, true, false, || true), (true, false), "no room: the display copy, drawn apart");
    assert_eq!(decide(true, true, true, || panic!("not asked")), (false, true), "room: the projected copy, merged");
    assert_eq!(decide(true, true, false, || false), (false, true), "no display copy to be had: held anyway, merged");
    assert_eq!(decide(true, false, false, || panic!("not asked")), (false, true), "labels hold it anyway");
    assert_eq!(decide(false, true, false, || true), (true, true), "not merging: as ever");
}

/// Drawn with no room planned, a layer whose projected copy is held anyway (too small for a
/// display copy) merges and says nothing.
#[test]
fn a_layer_holding_its_full_copy_anyway_merges_without_room() {
    let mut m = parcels("a", "a", true);
    m.layers[0].labels.enabled = false;
    approximations::take();
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(Some(0)));
    let r = render(&mut m, &view()).unwrap();
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(None));
    let notes = approximations::take();
    assert!(!dark(at(&r, 0)), "merged: no outline between the two");
    assert!(!merged_said(&notes, "memory"), "{notes:?}");
}
