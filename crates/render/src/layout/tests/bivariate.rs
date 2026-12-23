//! The key of a layer drawn by two variables (#5197).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::Renderer;
use rustgis_map::layout::{BivariateKey, bivariate_grid};

/// The biscale "DkBlue" colours, bottom row first, each row from the left.
const COLOURS: [Rgba; 9] = [
    Rgba::rgb(0xE8, 0xE8, 0xE8),
    Rgba::rgb(0xAC, 0xE4, 0xE4),
    Rgba::rgb(0x5A, 0xC8, 0xC8),
    Rgba::rgb(0xDF, 0xB0, 0xD6),
    Rgba::rgb(0xA5, 0xAD, 0xD3),
    Rgba::rgb(0x56, 0x98, 0xB9),
    Rgba::rgb(0xBE, 0x64, 0xAC),
    Rgba::rgb(0x8C, 0x62, 0xAA),
    Rgba::rgb(0x3B, 0x49, 0x94),
];

/// A map of one point layer, "Two", of nine classes "1-1" to "3-3" (x first), the class at cell
/// `i` with `i + 1` features.
pub(crate) fn nine() -> Map {
    let mut d = Dataset::new("Two", GeometryType::Point, vec![Field::new("class", FieldType::Text)]);
    let value = |i: usize| format!("{}-{}", i % 3 + 1, i / 3 + 1);
    for i in 0..9 {
        for n in 0..=i {
            d.push(Some(Geometry::Point(Coord::new(i as f64, n as f64))), vec![Value::Text(value(i))]);
        }
    }
    let mut map = Map::new("m");
    let id = map.add_dataset(d);
    let l = map.layers.iter_mut().find(|l| l.id == id).unwrap();
    let base = rustgis_map::Symbol::default_for(GeometryType::Point, 0);
    let mut r = Renderer::unique(&l.dataset, &[], "class", rustgis_map::Ramp::Ember, base).unwrap();
    let Renderer::Unique { classes, .. } = &mut r else { panic!("{r:?}") };
    for (i, colour) in COLOURS.into_iter().enumerate() {
        classes.iter_mut().find(|(v, _)| *v == value(i)).unwrap().1.fill = colour;
    }
    l.renderer = r;
    map
}

/// A layout with `key` in a box of 60 by 60 mm at (10, 10).
fn keyed(map: &Map, change: impl FnOnce(&mut BivariateKey)) -> (Layout, u32) {
    let mut layout = colorbar_layout(map, Orientation::Horizontal, false, "");
    layout.elements.retain(|e| matches!(e.kind, ElementKind::MapFrame { .. }));
    let mut key = BivariateKey::new(layout.first_frame().unwrap(), "Two".into());
    change(&mut key);
    let id = layout.add("Key", (10.0, 10.0, 60.0, 60.0), ElementKind::Bivariate(key));
    (layout, id)
}

fn page(layout: &Layout, map: &Map) -> Pixmap {
    render(layout, &mut [map.clone()], 96.0, &PageInfo::default()).unwrap()
}

fn key_of(layout: &Layout, id: u32) -> &BivariateKey {
    match &layout.element(id).unwrap().kind {
        ElementKind::Bivariate(key) => key,
        k => panic!("{k:?}"),
    }
}

/// The colour in the corner of each cell of the key on `page`, bottom row first, clear of its share.
fn cells(layout: &Layout, id: u32, map: &Map, page: &Pixmap) -> Vec<(u8, u8, u8)> {
    let k = PT_PER_MM as f32;
    let r = Rect::from_xywh(10.0 * k, 10.0 * k, 60.0 * k, 60.0 * k).unwrap();
    let key = key_of(layout, id);
    let grid = bivariate_grid(&map.layers[0], &key.x_classes, &key.y_classes).unwrap();
    let plan = crate::layout::bivariate_plan(r, key, &grid, 1.0);
    let ((x, y), cell) = plan.grid();
    let at = |i: usize| (x + (i % 3) as f32 * cell + 4.0, y - (i / 3) as f32 * cell - 4.0);
    (0..9).map(at).map(|(x, y)| rgb(page, x as u32, y as u32)).collect()
}

fn plain(colours: [Rgba; 9]) -> Vec<(u8, u8, u8)> {
    colours.iter().map(|c| (c.r(), c.g(), c.b())).collect()
}

#[test]
fn nine_cells_show_the_layers_colours_with_x_to_the_right_and_y_upward() {
    let mut map = nine();
    let (layout, id) = keyed(&map, |key| {
        (key.x_title, key.y_title, key.shares) = ("Income".into(), "Forest".into(), true);
    });
    assert_eq!(cells(&layout, id, &map, &page(&layout, &map)), plain(COLOURS));
    // It follows the layer: a class recoloured shows its new colour.
    let Renderer::Unique { classes, .. } = &mut map.layers[0].renderer else { panic!() };
    classes.iter_mut().find(|(v, _)| v == "3-1").unwrap().1.fill = Rgba::rgb(250, 10, 10);
    let mut colours = COLOURS;
    colours[2] = Rgba::rgb(250, 10, 10);
    assert_eq!(cells(&layout, id, &map, &page(&layout, &map)), plain(colours));
    // The order given turns the axes round.
    let turned: Vec<String> = ["3", "2", "1"].map(String::from).to_vec();
    let (layout, id) = keyed(&nine(), |key| key.x_classes = turned);
    let mut colours = COLOURS;
    colours.chunks_mut(3).for_each(<[Rgba]>::reverse);
    assert_eq!(cells(&layout, id, &nine(), &page(&layout, &nine())), plain(colours));
}

/// Each axis' arrow has its head at the end of the higher classes.
#[test]
fn the_arrows_point_to_the_higher_classes() {
    let map = nine();
    let (layout, id) = keyed(&map, |_| {});
    let page = page(&layout, &map);
    let k = PT_PER_MM as f32;
    let r = Rect::from_xywh(10.0 * k, 10.0 * k, 60.0 * k, 60.0 * k).unwrap();
    let plan = crate::layout::bivariate_plan(r, key_of(&layout, id), &bivariate_grid(&map.layers[0], &[], &[]).unwrap(), 1.0);
    let ((x, y), cell) = plan.grid();
    let (left, under) = plan.beside(0.0);
    let inked = |x: f32, y: f32, w: f32, h: f32| {
        let pixels = (y as u32..(y + h) as u32).flat_map(|py| (x as u32..(x + w) as u32).map(move |px| (px, py)));
        pixels.filter(|(px, py)| rgb(&page, *px, *py) != (255, 255, 255)).count()
    };
    let (across, end) = (3.0 * cell, 5.0);
    let (low, high) = (inked(x, y + 2.0, end, under - 2.0), inked(x + across - end, y + 2.0, end, under - 2.0));
    assert!(low > 0 && high > low, "x: {low} {high}");
    let (low, high) = (inked(x - left, y - end, left - 2.0, end), inked(x - left, y - across, left - 2.0, end));
    assert!(low > 0 && high > low, "y: {low} {high}");
}

/// The plan keeps the titles, arrows and grid apart and in the box, at any size of either.
#[test]
fn the_grid_its_arrows_and_titles_stay_in_the_box() {
    let map = nine();
    let long = "Share of the population with a complete higher education in the last census";
    for (w, h) in [(60.0, 60.0), (120.0, 40.0), (30.0, 90.0), (18.0, 18.0), (3.0, 3.0)] {
        for (title, pt) in [("", 8.0), ("Income", 8.0), (long, 8.0), (long, 20.0), (long, 100.0)] {
            let (layout, id) = keyed(&map, |key| {
                (key.x_title, key.y_title, key.text_size) = (title.into(), title.into(), pt);
            });
            let grid = bivariate_grid(&map.layers[0], &[], &[]).unwrap();
            let r = Rect::from_xywh(7.0, 9.0, w * 3.78, h * 3.78).unwrap();
            let plan = crate::layout::bivariate_plan(r, key_of(&layout, id), &grid, 1.0);
            let ((x, y), cell) = plan.grid();
            let (left, under) = plan.beside(pt as f32 * 1.33);
            let said = format!("{w} x {h} mm, '{title}' at {pt}: {left} {under} {cell}");
            // A pixel for the corner's rounding.
            assert!(cell > 0.0 && x - left >= r.left() - 1.0 && x + 3.0 * cell <= r.right() + 1.0, "{said}");
            assert!(y - 3.0 * cell >= r.top() - 1.0 && y + under <= r.bottom() + 1.0, "{said}");
        }
    }
}

/// What is drawn stays in the box too, in a page of nothing else.
#[test]
fn a_key_draws_nothing_outside_its_box() {
    let map = nine();
    for title in ["Income", "Share of the population with a complete higher education in the last census"] {
        let (mut layout, id) = keyed(&map, |key| (key.x_title, key.y_title) = (title.into(), title.into()));
        layout.elements.iter_mut().for_each(|e| e.visible = e.id == id);
        let page = page(&layout, &map);
        let k = PT_PER_MM as f32;
        let inside = |px: u32, py: u32| [px, py].iter().all(|at| (10.0 * k - 1.0..70.0 * k + 1.0).contains(&(*at as f32)));
        let out = (0..page.height()).flat_map(|py| (0..page.width()).map(move |px| (px, py)));
        let out = out.filter(|(px, py)| !inside(*px, *py) && rgb(&page, *px, *py) != (255, 255, 255)).count();
        assert_eq!(out, 0, "{title}");
    }
}

#[test]
fn titles_and_shares_without_the_room_are_said() {
    let mut map = nine();
    let lost = |change: fn(&mut BivariateKey)| {
        let (layout, id) = keyed(&map, change);
        let losses = crate::layout::text_losses(&layout, std::slice::from_ref(&map), 96.0, &PageInfo::default());
        let clipped: Vec<(u32, String)> = losses.iter().map(|l| (l.id, l.name.clone())).collect();
        assert!(clipped.iter().all(|(i, _)| *i == id));
        crate::layout::clipped_text_notice(&layout, &clipped)
    };
    assert_eq!(lost(|key| (key.x_title, key.shares) = ("Income".into(), true)), None);
    let said = "Text is cut off in 1 layout element(s): Key (3); make the bivariate key larger, its axis titles shorter or its text \
                size smaller, so its titles and shares fit";
    let long = |key: &mut BivariateKey| key.x_title = "Income of the households ".repeat(8).trim().into();
    assert_eq!(lost(long).as_deref(), Some(said));
    // Without ink there is no title to lose.
    let inkless = |key: &mut BivariateKey| {
        key.x_title = "Income of the households ".repeat(8).trim().into();
        key.color = Some(rustgis_map::Rgba([0, 0, 0, 0]));
    };
    assert_eq!(lost(inkless), None);
    // The shares have an ink of their own.
    assert_eq!(lost(|key| (key.text_size, key.shares) = (30.0, true)).as_deref(), Some(said));
    let shares = |key: &mut BivariateKey| (key.text_size, key.shares, key.color) = (30.0, true, Some(rustgis_map::Rgba([0, 0, 0, 0])));
    assert_eq!(lost(shares).as_deref(), Some(said));
    // No size would write shares that can't be counted, which is said apart.
    map.layers[0].dataset.windowed = true;
    let (layout, _) = keyed(&map, |key| (key.text_size, key.shares) = (30.0, true));
    assert!(crate::layout::text_losses(&layout, std::slice::from_ref(&map), 96.0, &PageInfo::default()).is_empty());
}

/// A layer drawn another way since, or gone, leaves a grey placeholder, which an export says.
#[test]
fn a_layer_that_no_longer_fits_leaves_a_placeholder() {
    let mut map = nine();
    let (layout, id) = keyed(&map, |_| {});
    let grey = |map: &Map| rgb(&page(&layout, map), (12.0 * PT_PER_MM) as u32, (12.0 * PT_PER_MM) as u32) == (0xF0, 0xF1, 0xF3);
    assert!(!grey(&map));
    assert_eq!(crate::layout::colorbars_said(&layout, std::slice::from_ref(&map)), []);
    map.layers[0].renderer = Renderer::Single(rustgis_map::Symbol::default_for(GeometryType::Point, 0));
    assert!(grey(&map));
    let said = |maps: &[Map]| match &crate::layout::colorbars_said(&layout, maps)[..] {
        [(i, note)] if *i == id => note.clone(),
        said => panic!("{said:?}"),
    };
    let drawn = said(std::slice::from_ref(&map));
    let single = "the bivariate key \"Key\" draws an empty placeholder: 'Two' is drawn by a single symbol: ";
    assert!(drawn.loss == Some(rustgis_data::loss::LossCode::DroppedColorKey) && drawn.text.starts_with(single), "{drawn:?}");
    map.layers.clear();
    assert!(grey(&map));
    // The layer gone, then the map.
    let gone = "the bivariate key \"Key\" draws an empty placeholder: its map frame shows no layer 'Two'";
    let gone = rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedReference, gone);
    assert_eq!(said(std::slice::from_ref(&map)), gone);
    assert_eq!(said(&[]), gone);
}
