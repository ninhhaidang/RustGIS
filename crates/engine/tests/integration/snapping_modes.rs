//! The snapping modes beyond vertex, edge and line end (#4876): midpoints, intersections, circle
//! centers and quadrant points, and polygon centroids. The nearest point wins, whatever its kind.
use rustgis_engine::{
    Project, Session,
    cmd::design::{snap_at, snap_vertex_except},
    data::{Dataset, Feature, Geometry, VertexId},
    geom::{Coord, lonlat_to_merc, merc_to_lonlat},
};
use serde_json::json;

/// Stores metre-sized fixtures in the longitude/latitude coordinates used by feature layers.
fn c(x: f64, y: f64) -> Coord {
    merc_to_lonlat(Coord::new(x, y))
}

/// A session with one layer per geometry, at one Mercator metre per pixel.
fn session(layers: Vec<Geometry>) -> Session {
    let mut s = Session::new(Project::new("Snapping modes"));
    for (i, geometry) in layers.into_iter().enumerate() {
        let mut data = Dataset::new(format!("Targets {i}"), geometry.kind(), vec![]);
        data.features = vec![Feature { id: 1, geometry: Some(geometry), attrs: vec![] }].into();
        s.map_mut().add_dataset(data);
    }
    s.map_mut().camera.res = 1.;
    s
}

/// A closed ring of `n` points on a circle of `r` metres at `(x, y)`.
fn ring(n: usize, r: f64, x: f64, y: f64) -> Vec<Coord> {
    let mut points: Vec<Coord> = (0..n)
        .map(|i| {
            let a = i as f64 * std::f64::consts::TAU / n as f64;
            c(x + r * a.cos(), y + r * a.sin())
        })
        .collect();
    points.extend(points.first().copied());
    points
}

/// The closed ring of a square, from its lower left corner, in metres.
fn corners(x: f64, y: f64, side: f64) -> Vec<Coord> {
    [(x, y), (x + side, y), (x + side, y + side), (x, y + side), (x, y)].iter().map(|(x, y)| c(*x, *y)).collect()
}

/// A polygon of one square ring.
fn square(x: f64, y: f64, side: f64) -> Geometry {
    Geometry::Polygon(vec![vec![corners(x, y, side)]])
}

/// Turns snapping on with a two-pixel tolerance and only the named modes.
fn only(s: &mut Session, modes: &[&str]) {
    let mut p = json!({"on": true, "tolerancePx": 2, "vertex": false, "edge": false, "end": false,
        "midpoint": false, "intersection": false, "center": false, "quadrant": false, "geometricCenter": false});
    for m in modes {
        p[m] = json!(true);
    }
    s.run("edit.snapping", &p).unwrap();
}

/// Checks the kind and the place found, allowing projection rounding only.
fn hit(actual: Option<(Coord, &'static str)>, at: Coord, kind: &str) {
    let (found, what) = actual.expect("a snap target");
    assert_eq!(what, kind);
    assert!((found.x - at.x).abs() < 1e-9 && (found.y - at.y).abs() < 1e-9, "{found:?} != {at:?}");
}

/// A line snaps to the middle of an edge, though no vertex or edge switch is on.
#[test]
fn a_line_snaps_to_the_middle_of_an_edge() {
    let mut s = session(vec![Geometry::Line(vec![vec![c(0., 0.), c(100., 0.)]])]);
    only(&mut s, &["midpoint"]);
    hit(snap_at(&mut s, c(51., 1.)), c(50., 0.), "midpoint");
}

/// Two edges snap where they cross, whichever features and layers they belong to; edges that only
/// meet at a shared vertex, or never meet, give none.
#[test]
fn two_lines_snap_where_they_cross() {
    let down = Geometry::Line(vec![vec![c(0., 0.), c(100., 100.)]]);
    let up = Geometry::Line(vec![vec![c(0., 100.), c(100., 0.)]]);
    let mut s = session(vec![down, up]);
    only(&mut s, &["intersection"]);
    hit(snap_at(&mut s, c(51., 50.)), c(50., 50.), "intersection");
    assert!(snap_at(&mut s, c(60., 50.)).is_none(), "out of reach");
    // One feature of two parts crosses itself the same way.
    let both = Geometry::Line(vec![vec![c(0., 0.), c(100., 100.)], vec![c(0., 100.), c(100., 0.)]]);
    let mut s = session(vec![both]);
    only(&mut s, &["intersection"]);
    hit(snap_at(&mut s, c(50., 49.)), c(50., 50.), "intersection");
    // A bend is a vertex, not a crossing; parallel edges never cross.
    let bend = Geometry::Line(vec![vec![c(0., 0.), c(50., 0.), c(50., 50.)]]);
    let parallel = Geometry::Line(vec![vec![c(0., 10.), c(50., 10.)]]);
    let mut s = session(vec![bend, parallel]);
    only(&mut s, &["intersection"]);
    assert!(snap_at(&mut s, c(50., 1.)).is_none());
    assert!(snap_at(&mut s, c(25., 10.)).is_none());
}

/// A polygon ring that is round on the map has a center and four quadrant points; other rings none.
#[test]
fn a_circle_ring_gives_its_center_and_quadrant_points() {
    let circle = Geometry::Polygon(vec![vec![ring(64, 100., 1000., 1000.)]]);
    let mut s = session(vec![circle.clone()]);
    only(&mut s, &["center"]);
    hit(snap_at(&mut s, c(1001., 999.)), c(1000., 1000.), "center");
    assert!(snap_at(&mut s, c(1100., 1000.)).is_none(), "the quadrant switch is off");
    only(&mut s, &["quadrant"]);
    hit(snap_at(&mut s, c(1001., 1101.)), c(1000., 1100.), "quadrant");
    hit(snap_at(&mut s, c(899., 999.)), c(900., 1000.), "quadrant");
    assert!(snap_at(&mut s, c(1000., 1000.)).is_none(), "the center switch is off");
    // A hole that is a circle has them too.
    let holed = Geometry::Polygon(vec![vec![corners(0., 0., 1000.), ring(32, 50., 500., 500.)]]);
    let mut s = session(vec![holed]);
    only(&mut s, &["center"]);
    hit(snap_at(&mut s, c(500., 501.)), c(500., 500.), "center");
    // Squares, triangles, ellipses and rings with too few points are no circles.
    let ellipse: Vec<Coord> = ring(64, 100., 0., 0.).iter().map(|p| lonlat_to_merc(*p)).map(|p| c(p.x * 1.5, p.y)).collect();
    let few = ring(12, 100., 0., 0.);
    let triangle = vec![c(-100., -100.), c(100., -100.), c(0., 100.), c(-100., -100.)];
    for shape in [
        square(-100., -100., 200.),
        Geometry::Polygon(vec![vec![ellipse]]),
        Geometry::Polygon(vec![vec![few]]),
        Geometry::Polygon(vec![vec![triangle]]),
    ] {
        let mut s = session(vec![shape]);
        only(&mut s, &["center", "quadrant"]);
        assert!(snap_at(&mut s, c(0., 0.)).is_none());
    }
}

/// The centroid is a target only when asked for, and a hole moves it.
#[test]
fn the_centroid_is_off_until_asked() {
    let mut s = session(vec![square(0., 0., 100.)]);
    let r = s.run("edit.snapping", &json!({"on": true, "tolerancePx": 2, "vertex": false, "edge": false, "end": false})).unwrap();
    assert_eq!(
        (r["midpoint"].clone(), r["intersection"].clone(), r["center"].clone(), r["quadrant"].clone()),
        (json!(true), json!(true), json!(true), json!(true))
    );
    assert_eq!(r["geometricCenter"], json!(false));
    assert!(snap_at(&mut s, c(51., 50.)).is_none(), "a click near the middle of a parcel stays where it is");
    s.run("edit.snapping", &json!({"on": true, "geometricCenter": true})).unwrap();
    hit(snap_at(&mut s, c(51., 50.)), c(50., 50.), "geometricCenter");
    let out = s.run("edit.snap", &json!({"lon": c(51., 50.).x, "lat": c(51., 50.).y})).unwrap();
    assert_eq!(out["kind"], "geometricCenter");
    // The hole in the lower left takes the middle of the area to the upper right.
    let hole = vec![c(10., 10.), c(50., 10.), c(50., 50.), c(10., 50.), c(10., 10.)];
    let mut s = session(vec![Geometry::Polygon(vec![vec![corners(0., 0., 100.), hole]])]);
    only(&mut s, &["geometricCenter"]);
    assert!(snap_at(&mut s, c(50., 50.)).is_none());
    let (at, _) = snap_at(&mut s, c(54., 54.)).expect("the centroid of the ring less its hole");
    let at = lonlat_to_merc(at);
    assert!((at.x - 53.8095).abs() < 1e-3 && (at.x - at.y).abs() < 1e-6, "{at:?}");
}

/// The nearest point wins whatever its kind, and a point of any kind beats the edge under the cursor.
#[test]
fn the_nearest_point_wins_whatever_its_kind() {
    let mut s = session(vec![Geometry::Line(vec![vec![c(0., 0.), c(6., 0.)]])]);
    s.run("edit.snapping", &json!({"on": true, "tolerancePx": 5})).unwrap();
    hit(snap_at(&mut s, c(2., 0.)), c(3., 0.), "midpoint");
    hit(snap_at(&mut s, c(1.2, 0.)), c(0., 0.), "end");
    // The edge under the cursor is only the fallback, as before.
    let mut s = session(vec![Geometry::Line(vec![vec![c(0., 0.), c(100., 0.)]])]);
    s.run("edit.snapping", &json!({"on": true, "tolerancePx": 5})).unwrap();
    hit(snap_at(&mut s, c(3., 0.)), c(0., 0.), "end");
    hit(snap_at(&mut s, c(25., 1.)), c(25., 0.), "edge");
}

/// A vertex being dragged still snaps to the middles and crossings of its own feature's other edges,
/// but not to its circle's center, which would follow it.
#[test]
fn a_dragged_vertex_snaps_to_its_features_other_edges() {
    let shape = Geometry::Line(vec![vec![c(0., 0.), c(100., 0.), c(100., 100.), c(0., 100.)]]);
    let mut s = session(vec![shape]);
    only(&mut s, &["midpoint"]);
    let layer = s.map().layers[0].id;
    let moving = Some((layer, 0, VertexId::new(0, 0, 0)));
    hit(snap_vertex_except(&mut s, c(100., 51.), moving), c(100., 50.), "midpoint");
    assert!(snap_vertex_except(&mut s, c(50., 1.), moving).is_none(), "the edge the vertex ends is moving too");
    let circle = Geometry::Polygon(vec![vec![ring(64, 100., 1000., 1000.)]]);
    let mut s = session(vec![circle]);
    only(&mut s, &["center", "quadrant", "geometricCenter"]);
    let layer = s.map().layers[0].id;
    assert!(snap_vertex_except(&mut s, c(1000., 1000.), Some((layer, 0, VertexId::new(0, 0, 3)))).is_none());
}

/// Junk geometry and crowds of edges never panic, and a crowd past the limit finds no crossing.
#[test]
fn hostile_geometry_never_panics() {
    let huge =
        Geometry::Line(vec![vec![Coord::new(0., 0.), Coord::new(1e300, 1e300)], vec![Coord::new(0., 1e300), Coord::new(1e300, -1e300)]]);
    let junk = Geometry::Polygon(vec![
        vec![vec![Coord::new(f64::NAN, 0.), Coord::new(1., f64::INFINITY), Coord::new(2., 2.)], vec![], vec![Coord::new(0., 0.)]],
        vec![],
    ]);
    let flat = Geometry::Line(vec![vec![Coord::new(1., 1.), Coord::new(1., 1.)], vec![]]);
    let mut s = session(vec![huge, junk, flat]);
    s.run("edit.snapping", &json!({"on": true, "tolerancePx": 100, "geometricCenter": true})).unwrap();
    for at in [Coord::new(0., 0.), Coord::new(1., 1.), Coord::new(1e300, 0.), Coord::new(f64::NAN, 0.)] {
        if let Some((found, _)) = snap_at(&mut s, at) {
            assert!(found.x.is_finite() && found.y.is_finite());
        }
    }
    // A hundred edges within reach cross each other; with more than 256 none is looked for.
    let crowd = |n: usize| Geometry::Line((0..n).map(|i| vec![c(0., i as f64 * 0.001), c(1., 1. - i as f64 * 0.001)]).collect());
    let (mut some, mut many) = (session(vec![crowd(100)]), session(vec![crowd(300)]));
    for s in [&mut some, &mut many] {
        only(s, &["intersection"]);
    }
    assert_eq!(snap_at(&mut some, c(0.5, 0.5)).map(|(_, kind)| kind), Some("intersection"));
    assert!(snap_at(&mut many, c(0.5, 0.5)).is_none());
}

/// A project that switched modes away from their defaults opens with them, and saves them again;
/// one saved with every mode as it starts holds none of the new keys.
#[test]
fn a_project_keeps_the_modes_it_changed() {
    let text = include_str!("../../../../schema/fixtures/snapping_modes.rgis");
    let mut s = Session::new(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    let sn = s.map().editing.snapping;
    assert!(sn.enabled && sn.vertex && !sn.edge && sn.end, "{sn:?}");
    assert!(!sn.midpoint && sn.intersection && sn.center && sn.quadrant && sn.geometric_center, "{sn:?}");
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["snapping-modes"]), "an older release must refuse what it would save away");
    let kept = &saved["maps"][0]["editing"]["snapping"];
    assert_eq!((kept["midpoint"].as_bool(), kept["geometric_center"].as_bool()), (Some(false), Some(true)), "{kept}");
    assert!(kept.get("quadrant").is_none(), "{kept}");
    let mut t = Session::new(Project::default());
    t.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
    assert_eq!(t.map().editing.snapping, sn);
    let plain = serde_json::to_value(Session::new(Project::default()).project).unwrap();
    assert_eq!(plain["maps"][0]["editing"]["snapping"].as_object().map(|o| o.len()), Some(5), "{plain}");
    assert!(plain.get("requires").is_none(), "{plain}");
}

/// Long edges whose boxes hold the pointer but that pass far from it don't use up the room for
/// crossings: the two lines crossing under the pointer are still found among three hundred.
#[test]
fn long_diagonals_far_from_the_pointer_do_not_hide_a_crossing() {
    let far = Geometry::Line((0..300).map(|i| vec![c(-1000., -1000. + 20. + i as f64), c(1000., 1000. + 20. + i as f64)]).collect());
    let down = Geometry::Line(vec![vec![c(-10., 10.), c(10., -10.)], vec![c(-10., -10.), c(10., 10.)]]);
    let mut s = session(vec![far, down]);
    only(&mut s, &["intersection"]);
    hit(snap_at(&mut s, c(0.5, 0.5)), c(0., 0.), "intersection");
}

/// A phase-shifted circle's quadrant points lie outside its vertices' bounding box and are still
/// found within the snapping tolerance.
#[test]
fn a_rotated_circle_snaps_to_quadrants_beyond_its_vertex_box() {
    let n = 16;
    let r = 1000.;
    let shift = std::f64::consts::PI / n as f64;
    let mut points: Vec<Coord> = (0..n)
        .map(|i| {
            let a = i as f64 * std::f64::consts::TAU / n as f64 + shift;
            c(r * a.cos(), r * a.sin())
        })
        .collect();
    points.extend(points.first().copied());
    let mut s = session(vec![Geometry::Polygon(vec![vec![points]])]);
    only(&mut s, &["quadrant"]);
    // Vertex max x is 1000 * cos(PI/16) ≈ 980.785, well inside the east quadrant at 1000 even with tol=2.
    hit(snap_at(&mut s, c(1000., 0.)), c(1000., 0.), "quadrant");
    hit(snap_at(&mut s, c(0., 1001.)), c(0., 1000.), "quadrant");
    hit(snap_at(&mut s, c(-1001., 0.)), c(-1000., 0.), "quadrant");
    hit(snap_at(&mut s, c(0., -1001.)), c(0., -1000.), "quadrant");
}

/// An unevenly spaced 16-point ring on a circle still snaps to its circle center and quadrants.
#[test]
fn an_unevenly_spaced_circle_snaps_to_its_center_and_quadrants() {
    let angles: [f64; 16] = [0., 30., 60., 90., 120., 150., 180., 210., 240., 255., 270., 285., 300., 315., 330., 345.];
    let mut points: Vec<Coord> = angles
        .iter()
        .map(|deg| {
            let rad = deg.to_radians();
            c(1000. * rad.cos(), 1000. * rad.sin())
        })
        .collect();
    points.extend(points.first().copied());
    let mut s = session(vec![Geometry::Polygon(vec![vec![points]])]);
    only(&mut s, &["center", "quadrant"]);
    hit(snap_at(&mut s, c(1., -1.)), c(0., 0.), "center");
    hit(snap_at(&mut s, c(1001., 0.)), c(1000., 0.), "quadrant");
    hit(snap_at(&mut s, c(0., -1001.)), c(0., -1000.), "quadrant");
}
