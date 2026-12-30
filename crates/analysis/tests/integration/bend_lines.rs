//! Bend Lines (#2523): each line becomes an arc to the left of its direction of travel.
use rustgis_analysis::{Inputs, Output, ToolResult};
use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm};
use rustgis_geom::{lonlat_to_merc, merc_to_lonlat};
use serde_json::json;

struct Layer {
    ds: Dataset,
    selected: Vec<usize>,
    work: Crs,
}

impl Inputs for Layer {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        (name == "input").then_some(&self.ds)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &self.selected
    }
    fn work_crs(&self) -> Crs {
        self.work
    }
}

fn layer() -> Layer {
    let ds = Dataset::new("input", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    Layer { ds, selected: vec![], work: Crs::LonLat }
}

fn path(xy: &[(f64, f64)]) -> Vec<Coord> {
    xy.iter().map(|&(x, y)| Coord::new(x, y)).collect()
}

fn add(l: &mut Layer, parts: &[&[(f64, f64)]], name: &str) {
    l.ds.push_next(Some(Geometry::Line(parts.iter().map(|p| path(p)).collect())), vec![Value::Text(name.into())]);
}

fn bend(l: &Layer, mut params: serde_json::Value) -> Result<ToolResult, String> {
    params["input"] = json!("input");
    rustgis_analysis::run("bendLines", l, &params)
}

fn dataset(r: ToolResult) -> Dataset {
    let Output::Layer(ds) = r.output else { panic!("expected a layer") };
    ds
}

fn parts(ds: &Dataset, row: usize) -> Vec<Vec<Coord>> {
    match ds.features[row].geometry.clone() {
        Some(Geometry::Line(parts)) => parts,
        other => panic!("expected a line, got {other:?}"),
    }
}

#[test]
fn bend_lines_arcs_each_way_to_its_own_side() {
    let mut l = layer();
    add(&mut l, &[&[(0., 0.), (10., 0.)]], "there");
    add(&mut l, &[&[(10., 0.), (0., 0.)]], "back");
    let r = bend(&l, json!({"vertices": 25, "bulge": 0.2})).unwrap();
    assert!(r.losses.is_empty(), "{:?}", r.losses);
    assert_eq!(r.messages, ["Bend Lines: 2 line(s) bent"]);
    let ds = dataset(r);
    assert_eq!(ds.name, "input_Bent");
    assert_eq!(ds.features.len(), 2);
    // A fifth of the length, in the plane the arc is made in.
    let apex = merc_to_lonlat(Coord::new(0.0, 0.2 * lonlat_to_merc(Coord::new(10.0, 0.0)).x)).y;
    for (row, name, from, to, north) in [(0, "there", 0.0, 10.0, 1.0), (1, "back", 10.0, 0.0, -1.0)] {
        assert_eq!(ds.features[row].attrs, [Value::Text(name.into())]);
        let line = parts(&ds, row).remove(0);
        assert_eq!(line.len(), 25);
        assert_eq!(line.first(), Some(&Coord::new(from, 0.0)));
        assert_eq!(line.last(), Some(&Coord::new(to, 0.0)));
        assert!((line[12].x - 5.0).abs() < 1e-9 && (line[12].y - north * apex).abs() < 1e-9, "{:?}", line[12]);
        assert!(line[1..24].iter().all(|c| c.y * north > 0.0), "{name}");
    }
}

#[test]
fn bend_lines_says_what_it_leaves_out_and_what_it_copies() {
    let mut l = layer();
    add(&mut l, &[&[(0., 0.), (3., 4.), (10., 0.)]], "via");
    add(&mut l, &[&[(1., 1.), (1., 1.)]], "nowhere");
    add(&mut l, &[&[(0., 0.), (1., 0.), (0., 0.)]], "closed");
    add(&mut l, &[&[(2., 2.)], &[]], "short");
    add(&mut l, &[&[(f64::NAN, 0.), (1., 0.)]], "bad");
    add(&mut l, &[&[(0., 95.), (1., 0.)]], "past");
    add(&mut l, &[&[(0., 0.), (1., 0.)], &[(5., 5.), (5., 5.)]], "multi");
    l.ds.push_next(None, vec![Value::Text("none".into())]);
    let r = bend(&l, json!({})).unwrap();
    let lost: Vec<_> = r.losses.iter().map(|l| (Some(l.code), l.text.as_str())).collect();
    assert_eq!(
        lost,
        [(
            LossCode::from_id("dropped.bent-vertices"),
            "Bend Lines: 1 line(s) with more than two vertices bent between their ends; the vertices between were left out"
        )]
    );
    assert_eq!(
        r.messages,
        [
            "Bend Lines: 2 line(s) bent",
            "Bend Lines: 5 line(s) with no length between their ends copied as they are",
            "Bend Lines: 2 line(s) copied as they are: an end is missing or infinite, or the arc would pass a pole or be too large to compute",
        ]
    );
    let ds = dataset(r);
    assert_eq!(ds.features.len(), 8);
    assert_eq!(parts(&ds, 0)[0].len(), 24);
    for row in [1, 2, 3, 5] {
        assert_eq!(ds.features[row].geometry, l.ds.features[row].geometry, "row {row}");
    }
    // By bits: its NaN is equal to nothing.
    let bits = |parts: Vec<Vec<Coord>>| -> Vec<Vec<(u64, u64)>> {
        parts.iter().map(|p| p.iter().map(|c| (c.x.to_bits(), c.y.to_bits())).collect()).collect()
    };
    assert_eq!(bits(parts(&ds, 4)), bits(parts(&l.ds, 4)));
    let multi = parts(&ds, 6);
    assert_eq!((multi.len(), multi[0].len()), (2, 24));
    assert_eq!(multi[1], path(&[(5., 5.), (5., 5.)]));
    assert_eq!(ds.features[7].geometry, None);
}

#[test]
fn bend_lines_crosses_the_antimeridian_the_short_way() {
    let mut l = layer();
    add(&mut l, &[&[(170., 10.), (-170., 10.)]], "east");
    let r = bend(&l, json!({})).unwrap();
    assert!(r.losses.is_empty(), "{:?}", r.losses);
    let line = parts(&dataset(r), 0).remove(0);
    assert_eq!(line.last(), Some(&Coord::new(190., 10.)));
    assert!(line.iter().all(|c| (170. ..=190.).contains(&c.x) && c.y >= 10.0 - 1e-9), "{line:?}");
}

#[test]
fn bend_lines_copies_an_arc_that_would_pass_a_pole() {
    let mut l = layer();
    add(&mut l, &[&[(-90., 89.), (90., 89.)]], "over");
    let r = bend(&l, json!({"bulge": 1})).unwrap();
    assert_eq!(r.messages[0], "Bend Lines: 0 line(s) bent");
    assert!(r.messages[1].contains("would pass a pole"), "{:?}", r.messages);
    assert_eq!(dataset(r).features[0].geometry, l.ds.features[0].geometry);
}

#[test]
fn bend_lines_bends_only_the_selected_lines() {
    let mut l = layer();
    add(&mut l, &[&[(0., 0.), (1., 0.)]], "no");
    add(&mut l, &[&[(0., 0.), (2., 0.)]], "yes");
    l.selected = vec![1, usize::MAX];
    let ds = dataset(bend(&l, json!({})).unwrap());
    assert_eq!(ds.features.len(), 1);
    assert_eq!(ds.features[0].attrs, [Value::Text("yes".into())]);
}

#[test]
fn bend_lines_refuses_bad_parameters_and_fills_blank_ones() {
    let mut l = layer();
    add(&mut l, &[&[(0., 0.), (1., 0.)]], "a");
    for bulge in [json!(0), json!(-0.2), json!(1.5), json!("1e400"), json!("abc")] {
        let e = bend(&l, json!({"bulge": bulge})).unwrap_err();
        assert!(e.contains("Bend Lines: Bulge must be a number above 0 and at most 1"), "{bulge}: {e}");
    }
    for vertices in [json!(2), json!(2.5), json!(1001), json!("1e400"), json!("abc")] {
        let e = bend(&l, json!({"vertices": vertices})).unwrap_err();
        assert!(e.contains("Bend Lines: Vertices must be a whole number from 3 to 1000"), "{vertices}: {e}");
    }
    for params in [json!({}), json!({"bulge": "", "vertices": " "}), json!({"bulge": null, "vertices": null})] {
        let ds = dataset(bend(&l, params).unwrap());
        assert_eq!(parts(&ds, 0)[0].len(), 24);
    }
    let points = Layer { ds: Dataset::new("input", GeometryType::Point, vec![]), selected: vec![], work: Crs::LonLat };
    assert_eq!(bend(&points, json!({})).unwrap_err(), "Bend Lines needs a line layer");
}

#[test]
fn bend_lines_keeps_bent_endpoints_and_copied_parts() {
    let mut l = layer();
    for (xy, name) in [([(0., 0.), (1., 0.)], "bent"), ([(2., 2.), (2., 2.)], "copied")] {
        let zm = Zm::new(Some(vec![1.0, 2.0]), None).unwrap();
        let shape = Shape::with_zm(Geometry::Line(vec![path(&xy)]), zm).unwrap();
        l.ds.push_next_shape(Some(shape), vec![Value::Text(name.into())]);
    }
    let r = bend(&l, json!({})).unwrap();
    let dropped: Vec<_> = r.losses.iter().filter(|l| l.code == LossCode::DroppedZm).map(|l| l.text.as_str()).collect();
    assert!(matches!(&dropped[..], [text] if text.contains("22 new arc")), "{dropped:?}");
    let ds = dataset(r);
    let bent = ds.features.zm(0).unwrap();
    let z = bent.z().unwrap();
    assert_eq!((z.first(), z.last()), (Some(&1.0), Some(&2.0)));
    assert!(z[1..23].iter().all(|v| v.is_nan()));
    assert_eq!(ds.features.zm(1).as_deref().and_then(Zm::z), Some(&[1.0, 2.0][..]));
}

#[test]
fn bend_lines_works_in_a_projected_layers_own_system() {
    let mut l = layer();
    l.work = Crs::Epsg(32616);
    l.ds.crs = Some(Crs::Epsg(32616));
    add(&mut l, &[&[(500_000., 1_600_000.), (500_000., 1_601_000.)]], "north");
    let ds = dataset(bend(&l, json!({"vertices": 3, "bulge": 0.5})).unwrap());
    assert_eq!(ds.crs, Some(Crs::Epsg(32616)));
    // Left of north is west, by half the length, measured flat.
    assert_eq!(parts(&ds, 0)[0], path(&[(500_000., 1_600_000.), (499_500., 1_600_500.), (500_000., 1_601_000.)]));
}

#[test]
fn bend_lines_says_an_arc_too_large_to_compute_is_copied() {
    let mut l = layer();
    l.work = Crs::Epsg(32616);
    add(&mut l, &[&[(-1e308, 0.), (1e308, 0.)]], "huge");
    let r = bend(&l, json!({})).unwrap();
    assert_eq!(r.messages[0], "Bend Lines: 0 line(s) bent");
    assert!(r.messages[1].ends_with("or be too large to compute"), "{:?}", r.messages);
    assert_eq!(dataset(r).features[0].geometry, l.ds.features[0].geometry);
}

#[test]
fn bend_lines_keeps_distinct_heights_at_copied_coincident_vertices() {
    let mut l = layer();
    let parts_in = vec![path(&[(0., 0.), (1., 0.)]), path(&[(2., 2.), (2., 2.)])];
    let zm = Zm::new(Some(vec![1.0, 2.0, 3.0, 4.0]), None).unwrap();
    let shape = Shape::with_zm(Geometry::Line(parts_in.clone()), zm).unwrap();
    l.ds.push_next_shape(Some(shape), vec![Value::Text("both".into())]);
    let r = bend(&l, json!({})).unwrap();
    assert_eq!(r.messages, ["Bend Lines: 1 line(s) bent", "Bend Lines: 1 line(s) with no length between their ends copied as they are"]);
    let dropped: Vec<_> = r.losses.iter().map(|l| l.code).collect();
    assert_eq!(dropped, [LossCode::DroppedZm]);
    let ds = dataset(r);
    let zm = ds.features.zm(0).unwrap();
    let z = zm.z().unwrap();
    assert_eq!(z[0], 1.0);
    assert_eq!(&z[23..], [2.0, 3.0, 4.0]);
    assert!(z[1..23].iter().all(|v| v.is_nan()));
    let out = parts(&ds, 0);
    assert_eq!((out[0].len(), &out[1]), (24, &parts_in[1]));
}

#[test]
fn bend_lines_refuses_arcs_past_its_memory_budget() {
    let mut l = layer();
    // 300,000 arcs of 1,000 vertices, twice each, are over 9 GiB: past the budget's ceiling.
    let many = vec![path(&[(0., 0.), (1., 0.)]); 300_000];
    l.ds.push_next(Some(Geometry::Line(many)), vec![Value::Text("many".into())]);
    let e = bend(&l, json!({"vertices": 1000})).unwrap_err();
    assert!(e.contains("Bend Lines: the arcs would need about") && e.ends_with("use fewer vertices, or select fewer lines"), "{e}");
}
