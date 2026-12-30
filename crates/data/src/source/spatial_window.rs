//! Spatial predicates for MySQL and SQL Server.
use super::{Extent, Reproject, Request, Result};

/// Bound the view before taking any whole-table or compatibility shortcut.
/// A failed projection must never turn a windowed request into a full scan.
pub(super) fn native_extent(req: &Request, all: Extent, reproject: &Reproject) -> Result<Option<Extent>> {
    let Some(e) = req.extent else { return Ok(None) };
    let native = reproject.database_extent(&e)?;
    // The table extent can be sampled; retain the existing shortcut for a view containing it.
    if !all.is_empty() && e.min_x <= all.min_x && e.min_y <= all.min_y && e.max_x >= all.max_x && e.max_y >= all.max_y {
        return Ok(None);
    }
    Ok(Some(native))
}

/// Geographic polygons use geodesic edges. SQL Server also needs clearance
/// from the poles and antimeridian. Projected boxes need neither correction.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Bounds {
    Planar,
    MysqlGeographic,
    SqlGeography,
}

/// A finite, counter-clockwise polygon for a SQL literal.
pub(super) fn polygon(n: &Extent, bounds: Bounds) -> Option<String> {
    let lonlat = bounds != Bounds::Planar;
    if n.is_empty() || ![n.min_x, n.min_y, n.max_x, n.max_y].iter().all(|v| v.is_finite()) {
        return None;
    }
    // Both servers take a geographic polygon's edges as geodesics, which leave a parallel toward
    // its pole, into the box on one side: a point every 10 degrees keeps them within a
    // tenth of a degree (the sagitta, at most Δλ²/16 radians), and the box is padded by
    // that. (A point every degree is ten times slower to query.)
    let steps = if lonlat { ((n.width() / 10.0).ceil() as usize).clamp(1, 36) } else { 1 };
    let pad = if lonlat { (n.width() / steps as f64).to_radians().powi(2).to_degrees() / 16.0 } else { 0.0 };
    let margin = if bounds == Bounds::SqlGeography { 0.0001 } else { 0.0 };
    let (a, b, c, d) = if lonlat {
        (n.min_x.max(-180.0 + margin), (n.min_y - pad).max(-90.0 + margin), n.max_x.min(180.0 - margin), (n.max_y + pad).min(90.0 - margin))
    } else {
        (n.min_x, n.min_y, n.max_x, n.max_y)
    };
    // A box clamped to nothing (wholly past ±180°) has no ring; one of no width or height is
    // given a little, so its ring is a polygon.
    if a > c || b > d {
        return None;
    }
    // SQL Server geography expands a degenerate box toward smaller coordinates.
    let widen = |lo: f64, hi: f64| {
        if hi > lo {
            (lo, hi)
        } else if bounds == Bounds::SqlGeography {
            (lo - 1e-9, hi)
        } else {
            (lo, lo + 1e-9)
        }
    };
    let (a, c) = widen(a, c);
    let (b, d) = widen(b, d);
    let x = |i: usize| a + (c - a) * i as f64 / steps as f64;
    let mut ring: Vec<String> = (0..=steps).map(|i| format!("{} {b}", x(i))).collect();
    ring.extend((0..=steps).map(|i| format!("{} {d}", x(steps - i))));
    ring.push(format!("{a} {b}"));
    Some(format!("POLYGON(({}))", ring.join(", ")))
}
