//! RustGIS's WGS 84 geodesic measures against GeographicLib's reference geodesics (Karney,
//! "Algorithms for geodesics", J. Geodesy 87, 2013). `testdata/geodtest-100.dat` is every 100th
//! line of GeodTest-short.dat, so each of its ten kinds of geodesic (random, nearly antipodal,
//! short, ending near a pole, nearly meridional, …) gives ten. Each line holds lat1, lon1 (always
//! 0), azi1, lat2, lon2, azi2, s12 (metres, exact), a12, m12 and S12. The library is checked against
//! the full set in its own suite; these check what RustGIS adds on top: longitude/latitude order,
//! the ellipsoid, and the arguments each measure passes on.

use rustgis_geom::{Coord, wgs84_direct, wgs84_distance_m, wgs84_inverse, wgs84_length_m, wgs84_step_m};

/// One reference geodesic: its ends, its azimuths there and its length.
struct Geodesic {
    p1: Coord,
    azi1: f64,
    p2: Coord,
    azi2: f64,
    s12: f64,
}

/// How far the computed distances and positions may be from the reference: 0.1 µm, about ten times
/// what they differ by here, so another platform's rounding passes.
const NEAR_M: f64 = 1e-7;

fn geodesics() -> Vec<Geodesic> {
    include_str!("../testdata/geodtest-100.dat")
        .lines()
        .map(|line| {
            let v: Vec<f64> = line.split_whitespace().map(|t| t.parse().unwrap()).collect();
            assert_eq!(v.len(), 10, "{line}");
            Geodesic { p1: Coord::new(v[1], v[0]), azi1: v[2], p2: Coord::new(v[4], v[3]), azi2: v[5], s12: v[6] }
        })
        .collect()
}

/// The difference between two azimuths or longitudes, in degrees, across ±180°.
fn angle_off(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

#[test]
fn the_reference_geodesics_load() {
    assert_eq!(geodesics().len(), 100);
}

/// The inverse problem: each geodesic's length, and its azimuths at both ends. An azimuth is
/// checked by where it leads: the given distance along it from one end reaches the other. Its
/// angle alone can't be: for nearly antipodal ends a nanometre's change in where an end is swings
/// the azimuth by 10⁻⁵°, and for conjugate ends (the reduced length m12 is 0) several geodesics of
/// the same length join them, so any of their azimuths is right. A wrong one still misses.
#[test]
fn distances_and_azimuths_match_the_reference_geodesics() {
    for g in geodesics() {
        let (s12, azi1, azi2) = wgs84_inverse(g.p1, g.p2);
        assert!((s12 - g.s12).abs() < NEAR_M, "{:?} to {:?}: {s12} m, not {} m", g.p1, g.p2, g.s12);
        for (from, azi, to) in [(g.p1, azi1, g.p2), (g.p2, azi2 + 180.0, g.p1)] {
            let (reached, _) = wgs84_direct(from, azi, g.s12);
            let off = wgs84_distance_m(reached, to);
            assert!(off < NEAR_M, "from {from:?} at {azi}°: {reached:?}, {off} m from {to:?}");
        }
        // The distance and a two-point line's length are the same solve.
        assert_eq!(wgs84_distance_m(g.p1, g.p2).to_bits(), s12.to_bits());
        assert_eq!(wgs84_length_m(&[g.p1, g.p2]).to_bits(), s12.to_bits());
    }
}

/// The direct problem from each end: where the geodesic ends, and its azimuth there.
#[test]
fn destinations_match_the_reference_geodesics() {
    for g in geodesics() {
        let (p2, azi2) = wgs84_direct(g.p1, g.azi1, g.s12);
        let off = wgs84_distance_m(p2, g.p2);
        assert!(off < NEAR_M, "from {:?}: {p2:?}, {off} m from {:?}", g.p1, g.p2);
        assert!(angle_off(azi2, g.azi2) < 1e-8, "from {:?}: azimuth {azi2}°, not {}°", g.p1, g.azi2);
        // Back from the far end, facing the other way.
        let (p1, _) = wgs84_direct(g.p2, g.azi2 + 180.0, g.s12);
        let off = wgs84_distance_m(p1, g.p1);
        assert!(off < NEAR_M, "back from {:?}: {p1:?}, {off} m from {:?}", g.p2, g.p1);
    }
}

/// The short-step measure is within the millionth it promises of each geodesic: its own formula for
/// the short ones, the geodesic solve for the rest.
#[test]
fn short_steps_match_the_reference_geodesics() {
    for g in geodesics() {
        let step = wgs84_step_m(g.p1, g.p2);
        assert!((step - g.s12).abs() <= g.s12 * 1e-6, "{:?} to {:?}: {step} m, not {} m", g.p1, g.p2, g.s12);
    }
}
