use super::*;
use crate::raster::wkt::tests::{PlacementCase, metres_apart, placement_cases};

fn varuint(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return out;
        }
        out.push(b | 0x80);
    }
}

fn varint(v: i64) -> Vec<u8> {
    let (neg, mut m) = (v < 0, v.unsigned_abs());
    let mut first = (m & 0x3F) as u8 | if neg { 0x40 } else { 0 };
    m >>= 6;
    if m == 0 {
        return vec![first];
    }
    first |= 0x80;
    let mut out = vec![first];
    out.extend(varuint(m));
    out
}

fn utf16_bytes(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// A field for the test writer.
enum F {
    Oid,
    Text(&'static str),
    /// A text field with explicit flags and default bytes.
    TextDefault(&'static str, u8, &'static [u8]),
    /// A 16-bit integer field with explicit flags and default bytes.
    Short(&'static str, u8, &'static [u8]),
    Int(&'static str),
    /// A 64-bit floating point field.
    Double(&'static str),
    /// A 32-bit floating point field.
    Single(&'static str),
    Date(&'static str, u8),
    Shape {
        z: bool,
        wkt: &'static str,
    },
    /// The geometry field with a grid for heights and one for measures (thousandths from 0).
    ShapeZm(&'static str),
    /// A binary field.
    Blob(&'static str),
    /// A second geometry field, under its own name.
    Shape2(&'static str),
    /// A raster field (code 9); `Table::parse` refuses it.
    Raster(&'static str),
}

/// One row's stored values (the object ID stores nothing): `None` is null.
enum V {
    Text(Option<&'static str>),
    Short(Option<i16>),
    Int(Option<i32>),
    Double(Option<f64>),
    Single(Option<f32>),
    Blob(Vec<u8>),
    Date(Option<(f64, Option<i16>)>),
}

/// A minimal table (version 3) and its row index, as ArcGIS lays them out.
fn table(layer_flags: u32, fields: &[F], rows: &[Vec<V>]) -> (Vec<u8>, Vec<u8>) {
    let mut f = Vec::new();
    f.extend(4i32.to_le_bytes());
    f.extend((layer_flags | 0x100).to_le_bytes());
    f.extend((fields.len() as i16).to_le_bytes());
    let name = |f: &mut Vec<u8>, n: &str| {
        f.push(n.encode_utf16().count() as u8);
        f.extend(utf16_bytes(n));
        f.push(0);
    };
    let shape = |f: &mut Vec<u8>, field_name: &str, z: bool, m: bool, wkt: &str| {
        name(f, field_name);
        f.extend([7, 0, 7]);
        let w = utf16_bytes(wkt);
        f.extend((w.len() as i16).to_le_bytes());
        f.extend(w);
        f.push(1 | if m { 2 } else { 0 } | if z { 4 } else { 0 });
        for v in [0.0f64, 0.0, 1000.0] {
            f.extend(v.to_le_bytes());
        }
        for _ in 0..usize::from(m) + usize::from(z) {
            f.extend(0.0f64.to_le_bytes());
            f.extend(1000.0f64.to_le_bytes());
        }
        for _ in 0..1 + usize::from(m) + usize::from(z) {
            f.extend(0.001f64.to_le_bytes());
        }
        for v in [0.0f64, 0.0, 100.0, 100.0] {
            f.extend(v.to_le_bytes());
        }
        for _ in 0..(layer_flags & 0xC000_0000).count_ones() {
            f.extend([0.0f64, 100.0].iter().flat_map(|v| v.to_le_bytes()));
        }
        f.push(0);
        f.extend(1u32.to_le_bytes());
        f.extend(10.0f64.to_le_bytes());
    };
    for field in fields {
        match field {
            F::Oid => {
                name(&mut f, "OBJECTID");
                f.extend([6, 4, 2]);
            }
            F::Text(n) => {
                name(&mut f, n);
                f.push(4);
                f.extend(255i32.to_le_bytes());
                f.extend([5, 0]);
            }
            F::TextDefault(n, flag, default) => {
                name(&mut f, n);
                f.push(4);
                f.extend(255i32.to_le_bytes());
                f.push(*flag);
                f.extend(varuint(default.len() as u64));
                f.extend(*default);
            }
            F::Short(n, flag, default) => {
                name(&mut f, n);
                f.extend([0, 2, *flag, default.len() as u8]);
                f.extend(*default);
            }
            F::Int(n) => {
                name(&mut f, n);
                f.extend([1, 4, 5, 0]);
            }
            F::Double(n) => {
                name(&mut f, n);
                f.extend([3, 8, 5, 0]);
            }
            F::Single(n) => {
                name(&mut f, n);
                f.extend([2, 4, 5, 0]);
            }
            F::Date(n, kind) => {
                name(&mut f, n);
                f.extend([*kind, 8, 5, 0]);
            }
            F::Shape { z, wkt } => shape(&mut f, "SHAPE", *z, false, wkt),
            F::ShapeZm(wkt) => shape(&mut f, "SHAPE", true, true, wkt),
            F::Shape2(n) => shape(&mut f, n, false, false, ""),
            F::Blob(n) => {
                name(&mut f, n);
                f.extend([8, 0, 5]);
            }
            F::Raster(n) => {
                name(&mut f, n);
                f.push(9);
            }
        }
    }
    // Every field but the object ID can be null here (unless explicit flags clear bit 0), so each
    // nullable field has a bit in the null flags.
    let nullable_field = |f: &F| match f {
        F::Oid => false,
        F::TextDefault(_, flag, _) | F::Short(_, flag, _) => flag & 1 != 0,
        _ => true,
    };
    let nullable = fields.iter().filter(|f| nullable_field(f)).count();
    let mut t = vec![0u8; 40];
    t.extend((f.len() as i32).to_le_bytes());
    t.extend(&f);
    let mut offsets = Vec::new();
    for row in rows {
        let mut nulls = vec![0u8; nullable.div_ceil(8)];
        let mut body = Vec::new();
        let mut bit = 0usize;
        for (field, v) in fields.iter().filter(|f| !matches!(f, F::Oid)).zip(row.iter()) {
            let is_nullable = nullable_field(field);
            match v {
                V::Text(None) | V::Short(None) | V::Int(None) | V::Double(None) | V::Single(None) | V::Date(None) => {
                    if is_nullable && let Some(b) = nulls.get_mut(bit / 8) {
                        *b |= 1 << (bit % 8);
                    }
                }
                V::Text(Some(s)) => {
                    body.extend(varuint(s.len() as u64));
                    body.extend(s.as_bytes());
                }
                V::Short(Some(i)) => body.extend(i.to_le_bytes()),
                V::Int(Some(i)) => body.extend(i.to_le_bytes()),
                V::Double(Some(d)) => body.extend(d.to_le_bytes()),
                V::Single(Some(d)) => body.extend(d.to_le_bytes()),
                V::Date(Some((days, offset))) => {
                    body.extend(days.to_le_bytes());
                    if let Some(o) = offset {
                        body.extend(o.to_le_bytes());
                    }
                }
                V::Blob(b) => {
                    body.extend(varuint(b.len() as u64));
                    body.extend(b);
                }
            }
            if is_nullable {
                bit += 1;
            }
        }
        offsets.push(t.len() as u32);
        t.extend(((nulls.len() + body.len()) as i32).to_le_bytes());
        t.extend(nulls);
        t.extend(body);
    }
    let size = t.len() as i64;
    t[0..4].copy_from_slice(&3i32.to_le_bytes());
    t[4..8].copy_from_slice(&(rows.len() as i32).to_le_bytes());
    t[12..16].copy_from_slice(&5i32.to_le_bytes());
    t[24..32].copy_from_slice(&size.to_le_bytes());
    t[32..40].copy_from_slice(&40i64.to_le_bytes());
    let mut x = Vec::new();
    let blocks = offsets.len().div_ceil(1024).max(1);
    for v in [3i32, blocks as i32, rows.len() as i32, 4] {
        x.extend(v.to_le_bytes());
    }
    for i in 0..blocks * 1024 {
        x.extend(offsets.get(i).copied().unwrap_or(0).to_le_bytes());
    }
    x.extend([0u8; 16]);
    (t, x)
}

/// A polygon blob (type 5): one ring, scale 1000 from 0.
fn polygon(ring: &[(f64, f64)]) -> Vec<u8> {
    let mut b = varuint(5);
    b.extend(varuint(ring.len() as u64));
    b.extend(varuint(1));
    b.extend([0u8; 4]);
    let (mut px, mut py) = (0i64, 0i64);
    for &(x, y) in ring {
        let (ix, iy) = ((x * 1000.0).round() as i64, (y * 1000.0).round() as i64);
        b.extend(varint(ix - px));
        b.extend(varint(iy - py));
        (px, py) = (ix, iy);
    }
    b
}

/// The numbers of a column stored as deltas, in thousandths from 0.
fn deltas_of(values: impl Iterator<Item = f64>) -> Vec<u8> {
    let mut before = 0i64;
    values
        .flat_map(|v| {
            let at = (v * 1000.0).round() as i64;
            varint(at - std::mem::replace(&mut before, at))
        })
        .collect()
}

/// A blob of type `ty` whose parts hold `[x, y, z, m]`: a point's, or a multipoint's, line's or
/// polygon's. `m` is what follows the heights in place of the measures, when given.
fn zm_blob(ty: u64, parts: &[&[[f64; 4]]], m: Option<&[u8]>) -> Vec<u8> {
    let all = || parts.iter().flat_map(|p| p.iter());
    let (has_z, has_m) = carries(ty);
    let mut b = varuint(ty);
    if matches!(ty & 0xFF, 9 | 11 | 21 | 52) {
        let [x, y, z, m] = parts[0][0];
        let stored = |v: f64| varuint(if v.is_nan() { 0 } else { (v * 1000.0).round() as u64 + 1 });
        for (v, has) in [(x, true), (y, true), (z, has_z), (m, has_m)] {
            b.extend(if has { stored(v) } else { Vec::new() });
        }
        return b;
    }
    b.extend(varuint(all().count() as u64));
    let multipoint = matches!(ty & 0xFF, 18 | 20 | 28 | 53);
    if !multipoint {
        b.extend(varuint(parts.len() as u64));
    }
    b.extend([0u8; 4]);
    if !multipoint {
        b.extend(parts[..parts.len() - 1].iter().flat_map(|p| varuint(p.len() as u64)));
    }
    let (mut px, mut py) = (0i64, 0i64);
    for [x, y, ..] in all() {
        let (ix, iy) = ((x * 1000.0).round() as i64, (y * 1000.0).round() as i64);
        b.extend(varint(ix - px));
        b.extend(varint(iy - py));
        (px, py) = (ix, iy);
    }
    if has_z {
        b.extend(deltas_of(all().map(|v| v[2])));
    }
    match m {
        _ if !has_m => {}
        Some(bytes) => b.extend(bytes),
        None => b.extend(deltas_of(all().map(|v| v[3]))),
    }
    b
}

/// One table of `kind` with a grid for heights and measures, read from its `blobs`.
fn read_zm(kind: u32, wkt: &'static str, blobs: Vec<Vec<u8>>) -> (Dataset, ReadReport) {
    let rows: Vec<Vec<V>> = blobs.into_iter().map(|b| vec![V::Blob(b)]).collect();
    let made = table(kind | 0xC000_0000, &[F::Oid, F::ShapeZm(wkt)], &rows);
    read_files(&geodatabase(vec![("Survey", made)])).unwrap().remove(0)
}

/// A row's heights and measures.
fn zm_of(ds: &Dataset, row: usize) -> (Option<Vec<f64>>, Option<Vec<f64>>) {
    let zm = ds.features.zm(row);
    (zm.as_deref().and_then(Zm::z).map(<[f64]>::to_vec), zm.as_deref().and_then(Zm::m).map(<[f64]>::to_vec))
}

fn lost_zm(report: &ReadReport) -> usize {
    report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).count()
}

/// Points, multipoints, lines and polygons keep the heights and measures of their vertices (#726),
/// by the type's code or the general types' flags. A point with neither, and a shape whose
/// measures are marked absent, have none, and nothing is said.
#[test]
fn heights_and_measures_are_kept() {
    let nan = f64::NAN;
    let points = vec![
        zm_blob(11, &[&[[1.0, 2.0, 0.0, 7.5]]], None),
        zm_blob(9, &[&[[1.0, 2.0, 3.0, nan]]], None),
        zm_blob(21, &[&[[1.0, 2.0, nan, 4.0]]], None),
        zm_blob(11, &[&[[1.0, 2.0, nan, nan]]], None),
        zm_blob(52 | HAS_Z | HAS_M, &[&[[1.0, 2.0, 5.0, 6.0]]], None),
        [varuint(1), varuint(1001), varuint(2001)].concat(),
    ];
    let (ds, report) = read_zm(1, LONLAT, points);
    let got: Vec<_> = (0..ds.features.len()).map(|k| zm_of(&ds, k)).collect();
    let one = |v: f64| Some(vec![v]);
    assert_eq!(got, [(one(0.0), one(7.5)), (one(3.0), None), (None, one(4.0)), (None, None), (one(5.0), one(6.0)), (None, None)]);
    assert_eq!(lost_zm(&report), 0, "{:?}", report.messages);
    assert!(!ds.zm_dropped && ds.crs_block.as_ref().is_some_and(crate::crs_block::CrsBlock::is_unknown));

    // Heights fall below 0 and measures fall while heights rise; two vertices share a place.
    let (a, b) = ([[0.0, 0.0, -3.0, 9.0], [1.0, 0.0, 0.0, 8.0], [1.0, 0.0, 5.0, 7.0]], [[4.0, 4.0, 1.0, 2.0], [5.0, 4.0, 2.0, 1.0]]);
    let lines = vec![
        zm_blob(13, &[&a, &b], None),
        zm_blob(10, &[&a, &b], None),
        zm_blob(23, &[&a, &b], None),
        zm_blob(50 | HAS_Z | HAS_M, &[&a, &b], Some(&[66])),
        zm_blob(3, &[&a], None),
    ];
    let (ds, report) = read_zm(3, LONLAT, lines);
    let (z, m) = (Some(vec![-3.0, 0.0, 5.0, 1.0, 2.0]), Some(vec![9.0, 8.0, 7.0, 2.0, 1.0]));
    let got: Vec<_> = (0..ds.features.len()).map(|k| zm_of(&ds, k)).collect();
    assert_eq!(got, [(z.clone(), m.clone()), (z.clone(), None), (None, m), (z, None), (None, None)]);
    assert_eq!((lost_zm(&report), report.skipped), (0, 0), "{:?}", report.messages);

    let (ds, _) = read_zm(2, LONLAT, vec![zm_blob(18, &[&a], None), zm_blob(18, &[&a[..1]], Some(&[66]))]);
    assert_eq!([zm_of(&ds, 0), zm_of(&ds, 1)], [(Some(vec![-3.0, 0.0, 5.0]), Some(vec![9.0, 8.0, 7.0])), (Some(vec![-3.0]), None)]);
}

/// A ring with no area is left out with its heights and measures, and said, also when the polygon has
/// no other; those of the rings after it stay with their vertices.
#[test]
fn a_ring_left_out_takes_its_heights() {
    let ring = |side: f64, first: f64, hole: bool| -> Vec<[f64; 4]> {
        let corners = if hole { square(1.0, 1.0, side).into_iter().rev().collect() } else { square(0.0, 0.0, side) };
        corners.into_iter().zip(0..).map(|((x, y), k)| [x, y, first + f64::from(k), 100.0 - f64::from(k)]).collect()
    };
    let flat = [[0.0, 0.0, 70.0, 0.0], [5.0, 0.0, 71.0, 0.0], [0.0, 0.0, 72.0, 0.0]];
    let left_out = |r: &ReadReport| r.messages.iter().find(|n| n.loss == Some(crate::loss::LossCode::DroppedRing)).map(|n| n.text.clone());
    let whole = || zm_blob(15, &[&ring(9.0, 10.0, false), &ring(2.0, 20.0, true)], None);
    assert_eq!(left_out(&read_zm(4, LONLAT, vec![whole()]).1), None);
    let blobs = vec![zm_blob(15, &[&ring(9.0, 10.0, false), &flat, &ring(2.0, 20.0, true)], None), zm_blob(15, &[&flat], None)];
    let (ds, report) = read_zm(4, LONLAT, blobs);
    assert_eq!(left_out(&report).as_deref(), Some("Survey: 2 polygon rings have no area: left out"));
    assert!(ds.features.geometry(1).is_none());
    assert!(matches!(ds.features.geometry(0).as_deref(), Some(Geometry::Polygon(p)) if p.len() == 1 && p[0].len() == 2));
    let (z, m) = zm_of(&ds, 0);
    assert_eq!(z.unwrap(), [10.0, 11.0, 12.0, 13.0, 14.0, 20.0, 21.0, 22.0, 23.0, 24.0]);
    assert_eq!(m.unwrap(), [100.0, 99.0, 98.0, 97.0, 96.0, 100.0, 99.0, 98.0, 97.0, 96.0]);
    assert_eq!(lost_zm(&report), 0, "{:?}", report.messages);
}

/// Heights or measures cut short are left out, counted in one notice, and never on the wrong
/// vertices; heights read before measures cut short are kept.
#[test]
fn heights_that_cant_be_read_are_said() {
    let line = [[0.0, 0.0, 1.0, 2.0], [1.0, 0.0, 3.0, 4.0]];
    let whole = zm_blob(13, &[&line], None);
    let cut = |n: usize| whole[..whole.len() - n].to_vec();
    let (ds, report) = read_zm(3, LONLAT, vec![whole.clone(), cut(1), cut(5)]);
    assert!(zm_of(&ds, 0).0.is_some() && zm_of(&ds, 1) == (Some(vec![1.0, 3.0]), None) && zm_of(&ds, 2) == (None, None));
    assert!(ds.features.rows().all(|r| r.geometry().is_some()) && ds.zm_dropped);
    assert_eq!(lost_zm(&report), 1);
    assert!(report.messages.says(&format!("Survey: {}", unread(2))), "{:?}", report.messages);
}

/// The vertical system the WKT names is recorded for a layer with heights, and is still said to be
/// lost for one without.
#[test]
fn the_vertical_system_of_heights_is_recorded() {
    const NAP: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],VERTCS["NAP",VDATUM["Normaal_Amsterdams_Peil"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
    const ELLIPSOID: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],VERTCS["WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
    let said = |r: &ReadReport| r.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).count();
    let tall = || vec![zm_blob(9, &[&[[1.0, 2.0, 3.0, 0.0]]], None)];
    let (ds, report) = read_zm(1, NAP, tall());
    let block = ds.crs_block.as_ref().unwrap();
    assert!(!block.is_unknown() && block.name().is_some_and(|n| n.contains("NAP")), "{block:?}");
    assert_eq!(said(&report), 0, "{:?}", report.messages);
    let (ds, report) = read_zm(1, ELLIPSOID, tall());
    assert!(ds.crs_block.as_ref().unwrap().is_ellipsoidal());
    assert_eq!(said(&report), 0, "{:?}", report.messages);
    let (ds, report) = read_zm(1, NAP, vec![[varuint(1), varuint(1001), varuint(2001)].concat()]);
    assert_eq!((ds.crs_block, said(&report)), (None, 1), "{:?}", report.messages);
}

/// A vertex without a height or a measure is one or two steps below the grid's origin, as Esri's API
/// writes it: it has none, and nothing is lost. Values further below are read.
#[test]
fn a_vertex_without_a_value_has_none() {
    let line = [[0.0, 0.0, 1.0, 5.0], [1.0, 0.0, -0.001, -0.001], [2.0, 0.0, -0.005, 7.0]];
    let none = line.map(|[x, y, z, _]| [x, y, z, -0.001]);
    assert!(zm_blob(13, &[&none], None).ends_with(&[65, 0, 0]), "as Esri writes a line without measures");
    let (ds, report) = read_zm(3, LONLAT, vec![zm_blob(13, &[&line], None), zm_blob(13, &[&none], None)]);
    assert_eq!(told(&ds, 0), "[1.0, NaN, -0.005] [5.0, NaN, 7.0]");
    assert_eq!(told(&ds, 1), "[1.0, NaN, -0.005] []");
    assert_eq!(lost_zm(&report), 0, "{:?}", report.messages);
    // A multipatch's lowest height is that of the vertices that have one.
    let floor = multipatch(&[(2, vec![(0.0, 0.0, 3.0), (0.0, 10.0, -0.001), (10.0, 10.0, 4.0), (0.0, 0.0, 3.0)])]);
    let table = table(9 | 0x8000_0000, &[F::Oid, F::Shape { z: true, wkt: LONLAT }], &[vec![V::Blob(floor)]]);
    let (ds, report) = read_files(&geodatabase(vec![("Buildings", table)])).unwrap().remove(0);
    let z_min = ds.fields.iter().position(|f| f.name == "z_min").unwrap();
    assert_eq!((ds.value(0, z_min).as_f64(), lost_zm(&report)), (Some(3.0), 0), "{:?}", report.messages);
}

/// The byte a shape without measures holds in their place is also that of a first vertex without one:
/// the others' measures are read, with curves after them too.
#[test]
fn a_shape_without_measures_is_told_from_a_first_vertex_without_one() {
    let line = [[0.0, 0.0, 1.0, -0.002], [1.0, 0.0, 3.0, 7.0]];
    let curved = |m: Option<&[u8]>, cut: usize| {
        let flat = zm_blob(13, &[&line], m);
        // The general type, with a count of curves after the parts'.
        let mut b = varuint(50 | HAS_Z | HAS_M | HAS_CURVES);
        b.extend([2, 1, 2]);
        b.extend(&flat[varuint(13).len() + 2..]);
        for (kind, size) in [(1, 20), (5, 44 - cut)] {
            b.extend([0, kind]);
            b.extend(vec![0u8; size]);
        }
        b
    };
    let blobs = vec![zm_blob(13, &[&line], None), zm_blob(13, &[&line], Some(&[66])), curved(None, 0), curved(Some(&[66]), 0)];
    let (ds, report) = read_zm(3, LONLAT, blobs);
    let (one, none) = ("[1.0, 3.0] [NaN, 7.0]", "[1.0, 3.0] []");
    assert_eq!([0, 1, 2, 3].map(|row| told(&ds, row)), [one, none, one, none]);
    assert_eq!(lost_zm(&report), 0, "{:?}", report.messages);
    // One point has no measure either way; curves cut short leave no way to tell.
    for (kind, blob, z, lost) in [(2, zm_blob(18, &[&line[..1]], None), "[1.0] []", 0), (3, curved(None, 1), none, 1)] {
        let (ds, report) = read_zm(kind, LONLAT, vec![blob]);
        assert_eq!((told(&ds, 0).as_str(), lost_zm(&report)), (z, lost), "{:?}", report.messages);
    }
}

/// A multipatch's measures are always lost: a shape of another kind in its table whose own can't be
/// read is said beside them.
#[test]
fn other_shapes_in_a_multipatch_table_are_counted_too() {
    let floor = multipatch(&[(2, vec![(0.0, 0.0, 3.0), (0.0, 10.0, 4.0), (10.0, 10.0, 4.0), (0.0, 0.0, 3.0)])]);
    let point = zm_blob(11, &[&[[1.0, 2.0, 3.0, 7.0]]], None);
    let cut = point[..point.len() - 1].to_vec();
    for (blobs, notes) in [(vec![floor.clone(), point], 1), (vec![floor, cut], 2)] {
        let (_, report) = read_zm(9, LONLAT, blobs);
        assert!(report.messages.says(&format!("Survey: {}", crate::zm_note(Some(1)))), "{:?}", report.messages);
        assert_eq!(
            (lost_zm(&report), report.messages.says(&format!("Survey: {}", unread(1)))),
            (notes, notes == 2),
            "{:?}",
            report.messages
        );
    }
}

/// A multipatch in a table of another type has no fields for its heights, so they are said to be
/// lost; one without points has nothing to lose.
#[test]
fn a_multipatch_says_what_it_loses_and_an_empty_one_nothing() {
    let floor = multipatch(&[(2, vec![(0.0, 0.0, 3.0), (0.0, 10.0, 4.0), (10.0, 10.0, 4.0), (0.0, 0.0, 3.0)])]);
    // Polygons with heights alone, and multipatches with measures too.
    for (kind, blob, lost) in [(4 | HAS_Z, &floor, 1), (9 | HAS_Z | HAS_M, &floor, 1), (9 | HAS_Z | HAS_M, &multipatch(&[]), 0)] {
        let made = table(kind as u32, &[F::Oid, F::ShapeZm(LONLAT)], &[vec![V::Blob(blob.clone())]]);
        let (ds, report) = read_files(&geodatabase(vec![("Survey", made)])).unwrap().remove(0);
        assert_eq!((lost_zm(&report), ds.zm_dropped), (lost, lost == 1), "{kind:x}: {:?}", report.messages);
    }
}

/// What `n` features with values that can't be read say.
fn unread(n: usize) -> String {
    let features = if n == 1 { "1 feature".to_string() } else { format!("{n} features") };
    format!("{features} had Z or M values (heights or measures) that can't be read, which were dropped; any others are kept")
}

/// A row's heights, then its measures, as text: NaN isn't equal to itself.
fn told(ds: &Dataset, row: usize) -> String {
    let (z, m) = zm_of(ds, row);
    format!("{:?} {:?}", z.unwrap_or_default(), m.unwrap_or_default())
}

/// The bit for the grid of the measures is the lower one: a table with one for heights alone keeps
/// them.
#[test]
fn heights_alone_keep_their_grid() {
    let blob = zm_blob(10, &[&[[0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 3.0, 0.0]]], None);
    let (bytes, index) = table(3 | 0x8000_0000, &[F::Oid, F::Shape { z: true, wkt: LONLAT }], &[vec![V::Blob(blob)]]);
    let at = bytes.windows(utf16_bytes(LONLAT).len()).position(|w| w == utf16_bytes(LONLAT)).unwrap() + utf16_bytes(LONLAT).len();
    assert_eq!(bytes[at], 5, "GDAL and Esri set bit 4 for heights");
    let (ds, _) = read_files(&geodatabase(vec![("Survey", (bytes, index))])).unwrap().remove(0);
    assert_eq!(told(&ds, 0), "[1.0, 3.0] []");
}

/// A point's measure isn't read where its height is, in a table that says how to read only the
/// measures.
#[test]
fn a_height_without_a_grid_is_not_taken_for_a_measure() {
    let grid = |scale: f64| Grid { origin: 0.0, scale };
    let m = Some(grid(1000.0));
    let mut def = GeomDef { wkt: String::new(), wkt_unreadable: 0, x0: 0.0, y0: 0.0, xy_scale: 1000.0, z: None, m };
    let blob = zm_blob(11, &[&[[1.0, 2.0, 3.0, 7.0]]], None);
    let Ok(Decoded::Shape(read)) = decode_geometry(&blob, &def, &mut 0) else { panic!("a point") };
    assert!(read.shape.zm().is_none() && read.unread_zm);
    // Heights past what a number holds are lost too, a multipatch's among them.
    def.z = Some(grid(1e-310));
    let floor = multipatch(&[(2, vec![(0.0, 0.0, 1.0), (0.0, 10.0, 2.0), (10.0, 10.0, 3.0), (0.0, 0.0, 1.0)])]);
    let Ok(Decoded::Patch(patch)) = decode_geometry(&floor, &def, &mut 100) else { panic!("a multipatch") };
    assert!(patch.infinite_z && !patch.unread_z && patch.z.is_none() && patch.footprint.is_some());
}

/// GDAL's own geodatabase: heights and measures, one ring in another, in RD New with NAP heights.
#[test]
fn heights_gdal_writes_are_read() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (csv, gdb) = (dir.path().join("a.csv"), dir.path().join("a.gdb"));
    let polygon = "POLYGON ZM ((0 0 1 11,0 9 2 12,9 9 -3 13,9 0 4 14,0 0 1 11),(1 1 5 15,2 1 6 16,2 2 7 17,1 1 5 15))";
    std::fs::write(&csv, format!("WKT,name\n\"{polygon}\",a\n")).unwrap();
    let args = ["-f", "OpenFileGDB", "-a_srs", "EPSG:28992+5709", "-nlt", "POLYGONZM", "-nln", "zones"];
    let ogr2ogr = crate::source::gdal::program("ogr2ogr").unwrap();
    assert!(std::process::Command::new(ogr2ogr).args(args).arg(&gdb).arg(&csv).status().is_ok_and(|s| s.success()));
    let read = read_dir(&gdb, None).unwrap().layers;
    let (ds, report) = &read[0];
    let near = |got: Option<Vec<f64>>, want: &[f64]| {
        let got = got.unwrap();
        assert!(got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3), "{got:?} {want:?}");
    };
    let (z, m) = zm_of(ds, 0);
    near(z, &[1.0, 2.0, -3.0, 4.0, 1.0, 5.0, 6.0, 7.0, 5.0]);
    near(m, &[11.0, 12.0, 13.0, 14.0, 11.0, 15.0, 16.0, 17.0, 15.0]);
    assert_eq!(lost_zm(report), 0, "{:?}", report.messages);
    assert!(ds.crs_block.as_ref().and_then(crate::crs_block::CrsBlock::name).is_some_and(|n| n.contains("NAP")), "{:?}", ds.crs_block);
}

/// A multipatch blob (type 54 with Z): its parts' types and points.
fn multipatch(parts: &[(u64, Vec<(f64, f64, f64)>)]) -> Vec<u8> {
    let n: usize = parts.iter().map(|(_, p)| p.len()).sum();
    let mut b = varuint(54 | HAS_Z);
    b.extend(varuint(n as u64));
    b.extend(varuint(0));
    b.extend(varuint(parts.len() as u64));
    b.extend([0u8; 4]);
    for (_, p) in parts.iter().take(parts.len().saturating_sub(1)) {
        b.extend(varuint(p.len() as u64));
    }
    for (kind, _) in parts {
        b.extend(varuint(*kind));
    }
    let (mut px, mut py) = (0i64, 0i64);
    for (_, p) in parts {
        for &(x, y, _) in p {
            let (ix, iy) = ((x * 1000.0).round() as i64, (y * 1000.0).round() as i64);
            b.extend(varint(ix - px));
            b.extend(varint(iy - py));
            (px, py) = (ix, iy);
        }
    }
    let mut pz = 0i64;
    for (_, p) in parts {
        for &(_, _, z) in p {
            let iz = (z * 1000.0).round() as i64;
            b.extend(varint(iz - pz));
            pz = iz;
        }
    }
    b
}

const LONLAT: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;

/// A geodatabase's files: a catalog naming the given tables, which follow as a00000002….
fn geodatabase(tables: Vec<(&'static str, (Vec<u8>, Vec<u8>))>) -> Vec<(String, Vec<u8>)> {
    let rows: Vec<Vec<V>> = std::iter::once("GDB_SystemCatalog")
        .chain(tables.iter().map(|(n, _)| *n))
        .map(|n| vec![V::Text(Some(n)), V::Int(Some(0))])
        .collect();
    let (t, x) = table(0, &[F::Oid, F::Text("Name"), F::Int("FileFormat")], &rows);
    let mut files = vec![("a00000001.gdbtable".to_string(), t), ("a00000001.gdbtablx".to_string(), x)];
    for (i, (_, (t, x))) in tables.into_iter().enumerate() {
        files.push((format!("a{:08x}.gdbtable", i + 2), t));
        files.push((format!("a{:08x}.gdbtablx", i + 2), x));
    }
    files
}

/// The files of a geodatabase holding one polygon feature class, `Parcels`, for tests elsewhere in
/// the crate (an ArcGIS package's, #4159).
pub(crate) fn one_layer_geodatabase() -> Vec<(String, Vec<u8>)> {
    let fields = [F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name")];
    let rows = vec![vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Text(Some("a"))]];
    geodatabase(vec![("Parcels", table(4, &fields, &rows))])
}

/// The names [`list`] gives a geodatabase folder.
fn names(dir: &Path) -> Vec<String> {
    list(dir).unwrap().entries.into_iter().map(|e| e.name).collect()
}

fn read_files(files: &[(String, Vec<u8>)]) -> Result<Vec<(Dataset, ReadReport)>> {
    read("test", &|name: &str| Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())), None).map(|r| r.layers)
}

/// A square (clockwise, as ArcGIS stores outer rings) from (x, y) with side `s`.
fn square(x: f64, y: f64, s: f64) -> Vec<(f64, f64)> {
    vec![(x, y), (x, y + s), (x + s, y + s), (x + s, y), (x, y)]
}

#[test]
fn numbers_decode() {
    for v in [0u64, 1, 63, 64, 127, 128, 300, 1 << 40, u64::MAX >> 1] {
        assert_eq!(Cur::new(&varuint(v), 0).varuint(), Some(v), "{v}");
    }
    for v in [0i64, 1, -1, 63, -63, 64, -64, -65, 1_000_000, -1_000_000, 1 << 50] {
        assert_eq!(Cur::new(&varint(v), 0).varint(), Some(v), "{v}");
    }
    // Endless continuation bits and cut-short numbers are refused.
    assert_eq!(Cur::new(&[0xFF; 12], 0).varuint(), None);
    assert_eq!(Cur::new(&[0xFF; 12], 0).varint(), None);
    assert_eq!(Cur::new(&[0x80], 0).varuint(), None);
    assert_eq!(guid(&[0x67, 0x45, 0x23, 0x01, 0xAB, 0x89, 0xEF, 0xCD, 1, 2, 3, 4, 5, 6, 7, 8]), "{01234567-89AB-CDEF-0102-030405060708}");
    // 2000-01-01 is day 36,526 after 1899-12-30.
    assert_eq!(date(36_526.5, "YYYY-MM-DDTHH:mm:ss"), Value::Text("2000-01-01T12:00:00".into()));
}

#[test]
fn reads_a_feature_class_with_fields_nulls_and_holes() {
    let outer = square(0.0, 0.0, 10.0);
    // A hole: counterclockwise, in the same blob as a second part.
    let hole: Vec<(f64, f64)> = square(2.0, 2.0, 2.0).into_iter().rev().collect();
    let mut blob = varuint(5);
    blob.extend(varuint((outer.len() + hole.len()) as u64));
    blob.extend(varuint(2));
    blob.extend([0u8; 4]);
    blob.extend(varuint(outer.len() as u64));
    let (mut px, mut py) = (0i64, 0i64);
    for &(x, y) in outer.iter().chain(&hole) {
        let (ix, iy) = ((x * 1000.0) as i64, (y * 1000.0) as i64);
        blob.extend(varint(ix - px));
        blob.extend(varint(iy - py));
        (px, py) = (ix, iy);
    }
    let fields = [F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name"), F::Int("count")];
    let rows = vec![
        vec![V::Blob(blob), V::Text(Some("Gebäude")), V::Int(Some(7))],
        vec![V::Blob(polygon(&square(20.0, 20.0, 5.0))), V::Text(None), V::Int(None)],
    ];
    let files = geodatabase(vec![("Parcels", table(4, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    assert_eq!(layers.len(), 1);
    let (ds, report) = &layers[0];
    assert_eq!(ds.name, "Parcels");
    assert_eq!(ds.geometry_type, GeometryType::Polygon);
    assert_eq!(report.skipped, 0, "{report:?}");
    let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["OBJECTID", "name", "count"]);
    let rows: Vec<&crate::Feature> = ds.features.iter().collect();
    assert_eq!(rows[0].attrs, vec![Value::Int(1), Value::Text("Gebäude".into()), Value::Int(7)]);
    assert_eq!(rows[1].attrs, vec![Value::Int(2), Value::Null, Value::Null]);
    match &rows[0].geometry {
        Some(Geometry::Polygon(p)) => {
            assert_eq!(p.len(), 1, "one polygon");
            assert_eq!(p[0].len(), 2, "with its hole");
            assert_eq!(p[0][0][2], Coord::new(10.0, 10.0));
        }
        g => panic!("{g:?}"),
    }
}

#[test]
fn a_field_name_that_isnt_utf16_is_said() {
    let fields = [F::Oid, F::Text("Qname")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let notice = "of its field names or aliases couldn't be read";
    // A clean name: nothing said.
    let files = geodatabase(vec![("Clean", table(0, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    assert!(!layers[0].1.messages.iter().any(|m| m.contains(notice)), "{:?}", layers[0].1.messages);
    // Its first character made a lone surrogate (D800): replaced, and said with the count.
    let (mut t, x) = table(0, &fields, &rows);
    let at = t.windows(10).position(|w| w == utf16_bytes("Qname").as_slice()).unwrap();
    t[at..at + 2].copy_from_slice(&[0x00, 0xD8]);
    let layers = read_files(&geodatabase(vec![("Broken", (t, x))])).unwrap();
    let (ds, report) = &layers[0];
    assert_eq!(ds.fields[1].name, "\u{FFFD}name");
    let said = format!("Broken: 1 character {notice}: replaced or left out");
    let note = report.messages.iter().find(|m| m.as_str() == said);
    assert_eq!(note.map(|n| n.loss), Some(Some(crate::loss::LossCode::ChangedEncoding)), "{:?}", report.messages);
}

/// Two tables with the same loss each say it, by their own names: notes several tables share are
/// said once, so a note without the table's name would be said only for the first.
#[test]
fn two_tables_with_the_same_unreadable_name_each_say_it() {
    let fields = [F::Oid, F::Text("Qname")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let broken = || {
        let (mut t, x) = table(0, &fields, &rows);
        let at = t.windows(10).position(|w| w == utf16_bytes("Qname").as_slice()).unwrap();
        t[at..at + 2].copy_from_slice(&[0x00, 0xD8]);
        (t, x)
    };
    let layers = read_files(&geodatabase(vec![("First", broken()), ("Second", broken())])).unwrap();
    for (table, (_, report)) in ["First", "Second"].iter().zip(&layers) {
        let said = format!("{table}: 1 character of its field names or aliases couldn't be read: replaced or left out");
        assert!(report.messages.iter().any(|m| m.as_str() == said), "{:?}", report.messages);
    }
    // Clean tables: neither says it.
    let clean = || table(0, &fields, &rows);
    let layers = read_files(&geodatabase(vec![("First", clean()), ("Second", clean())])).unwrap();
    assert!(layers.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("couldn't be read"))), "{layers:?}");
}

/// Two tables whose names read the same once replaced each say what their name lost: notes that
/// tables share are said once, but not these.
#[test]
fn two_tables_whose_names_read_the_same_once_replaced_each_say_it() {
    let fields = [F::Oid, F::Text("name")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let mut files = geodatabase(vec![("Qtab", table(0, &fields, &rows)), ("Rtab", table(0, &fields, &rows))]);
    for (name, bad) in [(b"Qtab", 0xFF), (b"Rtab", 0xFE)] {
        let catalog = &mut files[0].1;
        let at = catalog.windows(4).position(|w| w == name).unwrap();
        catalog[at] = bad;
    }
    let layers = read_files(&files).unwrap();
    let said = "\u{FFFD}tab: 1 character of its name couldn't be read: replaced or left out";
    assert_eq!(layers.len(), 2);
    for (_, report) in &layers {
        assert!(report.messages.iter().any(|m| m.as_str() == said), "{:?}", report.messages);
    }
}

/// A table's name in the system catalog that isn't its encoding is read with it replaced and
/// said in that table's report; a clean name says nothing.
#[test]
fn a_table_name_that_cant_be_read_is_said() {
    let fields = [F::Oid, F::Text("name")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let mut files = geodatabase(vec![("Qtab", table(0, &fields, &rows)), ("Other", table(0, &fields, &rows))]);
    let clean = read_files(&files).unwrap();
    assert!(clean.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("couldn't be read"))), "{clean:?}");
    let catalog = &mut files[0].1;
    let at = catalog.windows(4).position(|w| w == b"Qtab").unwrap();
    catalog[at] = 0xFF;
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    assert_eq!(ds.name, "\u{FFFD}tab");
    let said = "\u{FFFD}tab: 1 character of its name couldn't be read: replaced or left out";
    let note = report.messages.iter().find(|m| m.as_str() == said);
    assert_eq!(note.map(|n| n.loss), Some(Some(crate::loss::LossCode::ChangedEncoding)), "{:?}", report.messages);
    assert!(!layers[1].1.messages.iter().any(|m| m.contains("couldn't be read")), "{:?}", layers[1].1.messages);
    // A control character in the name: kept in the layer's name, escaped in the notice.
    let catalog = &mut files[0].1;
    catalog[at] = 0x1B;
    catalog[at + 1] = 0xFF;
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    assert_eq!(ds.name, "\u{1B}\u{FFFD}ab");
    let said = "\\u{1b}\u{FFFD}ab: 1 character of its name couldn't be read: replaced or left out";
    assert!(report.messages.iter().any(|m| m.as_str() == said), "{:?}", report.messages);
    assert!(!report.messages.iter().any(|m| m.contains("\u{1B}")), "{:?}", report.messages);
}

/// With no WKT left, nothing says a WKT might have placed the layer.
#[test]
fn no_wkt_left_places_nothing_otherwise() {
    assert_eq!(placed_beside(Some(4326), None), "");
}

/// A text value with bytes that aren't its encoding (UTF-8 in this table) is read with them
/// replaced and said, once for the layer with the count; clean values say nothing.
#[test]
fn text_values_that_cant_be_read_are_said() {
    let fields = [F::Oid, F::Text("name")];
    let rows = vec![vec![V::Text(Some("Qval"))], vec![V::Text(Some("Qval"))]];
    let notice = "of its text values couldn't be read: replaced or left out";
    let (clean, x) = table(0, &fields, &rows);
    let said = |t: &[u8]| read_table("places", t, &x, None, None).unwrap().unwrap().1.messages;
    assert!(said(&clean).iter().all(|m| !m.contains(notice)), "{:?}", said(&clean));
    let mut t = clean.clone();
    let mut from = 0;
    for _ in 0..2 {
        let at = from + t[from..].windows(4).position(|w| w == b"Qval").unwrap();
        t[at] = 0xFF;
        from = at + 4;
    }
    let note = said(&t).into_vec().into_iter().find(|m| m.as_str() == format!("places: 2 characters {notice}"));
    assert_eq!(note.map(|n| n.loss), Some(Some(crate::loss::LossCode::ChangedEncoding)), "{:?}", said(&t));
}

/// The geometry field's name isn't kept as a field, so a character of it that can't be read isn't
/// said; one of a field kept is.
#[test]
fn only_kept_field_names_that_arent_utf16_are_said() {
    let fields = [F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name")];
    let rows = vec![vec![V::Blob(polygon(&square(20.0, 20.0, 5.0))), V::Text(Some("a"))]];
    let notice = "of its field names or aliases couldn't be read";
    let said = |what: &str| {
        let (mut t, x) = table(4, &fields, &rows);
        let at = t.windows(what.len() * 2).position(|w| w == utf16_bytes(what).as_slice()).unwrap();
        t[at..at + 2].copy_from_slice(&[0x00, 0xD8]);
        read_table("places", &t, &x, None, None).unwrap().unwrap().1.messages
    };
    assert!(said("SHAPE").iter().all(|m| !m.contains(notice)), "{:?}", said("SHAPE"));
    assert!(said("name").iter().any(|m| m.as_str() == format!("places: 1 character {notice}: replaced or left out")), "{:?}", said("name"));
}

/// A coordinate system's WKT that isn't all UTF-16 is said, with what placed the layer: the WKT,
/// or a code (WKID 4326), beside which the WKT is still read for what the code doesn't apply.
#[test]
fn a_coordinate_systems_unreadable_wkt_is_said_with_what_placed_the_layer() {
    let fields = [F::Oid, F::Shape { z: false, wkt: LONLAT }];
    let rows = vec![vec![V::Blob(polygon(&square(20.0, 20.0, 5.0)))]];
    let notice = "places: 1 character of its coordinate system (WKT) couldn't be read: replaced or left out";
    let (clean, x) = table(4, &fields, &rows);
    // The first letter of its name, GCS_WGS_1984, made a lone surrogate (D800).
    let mut t = clean.clone();
    let at = t.windows(8).position(|w| w == utf16_bytes("GCS_").as_slice()).unwrap();
    t[at..at + 2].copy_from_slice(&[0x00, 0xD8]);
    let said = |wkid: Option<u32>, t: &[u8]| read_table("places", t, &x, wkid, None).unwrap().unwrap().1.messages;
    assert!(said(None, &t).iter().any(|m| m.as_str() == notice), "{:?}", said(None, &t));
    let by_code = format!("{notice}; the layer is placed by its code, and the WKT read only for what the code doesn't apply");
    let note = said(Some(4326), &t).into_vec().into_iter().find(|m| m.as_str() == by_code);
    assert_eq!(note.map(|n| n.loss), Some(Some(crate::loss::LossCode::ChangedEncoding)), "{:?}", said(Some(4326), &t));
    // Its opening bracket made one instead: the WKT can't be read at all, so under the code it's
    // said that the WKT might have placed the layer otherwise.
    let mut broken = clean.clone();
    let at = broken.windows(14).position(|w| w == utf16_bytes("GEOGCS[").as_slice()).unwrap() + 12;
    broken[at..at + 2].copy_from_slice(&[0x00, 0xD8]);
    let unread = format!(
        "{notice}; with them the WKT can't be read, so the layer is placed by its code, and the WKT might have placed it otherwise"
    );
    assert!(said(Some(4326), &broken).iter().any(|m| m.as_str() == unread), "{:?}", said(Some(4326), &broken));
    // A clean WKT: nothing said either way.
    for wkid in [None, Some(4326)] {
        assert!(said(wkid, &clean).iter().all(|m| !m.contains("couldn't be read")), "{:?}", said(wkid, &clean));
    }
}

#[test]
fn a_multipatch_is_its_footprint_with_its_heights() {
    // A 10 m box from z 400 to 410: its roof as two triangles (a strip), a floor ring, and walls,
    // which show nothing from above.
    let roof = (0, vec![(0.0, 0.0, 410.0), (0.0, 10.0, 410.0), (10.0, 0.0, 410.0), (10.0, 10.0, 410.0)]);
    let floor = (2, vec![(0.0, 0.0, 400.0), (0.0, 10.0, 400.0), (10.0, 10.0, 400.0), (10.0, 0.0, 400.0), (0.0, 0.0, 400.0)]);
    let wall = (2, vec![(0.0, 0.0, 400.0), (0.0, 0.0, 410.0), (10.0, 0.0, 410.0), (10.0, 0.0, 400.0), (0.0, 0.0, 400.0)]);
    // A leaning wall: a sliver from above, which is left out too.
    let leaning = (6, vec![(0.0, 10.0, 400.0), (5.0, 10.003, 410.0), (10.0, 10.0, 400.0)]);
    // Only walls: the outline of its points stands in.
    let walls_only = vec![
        (2, vec![(30.0, 30.0, 0.0), (30.0, 30.0, 5.0), (40.0, 30.0, 5.0), (40.0, 30.0, 0.0), (30.0, 30.0, 0.0)]),
        (2, vec![(40.0, 30.0, 0.0), (40.0, 30.0, 5.0), (40.0, 40.0, 5.0), (40.0, 40.0, 0.0), (40.0, 30.0, 0.0)]),
    ];
    let fields = [F::Oid, F::Shape { z: true, wkt: LONLAT }, F::Text("name")];
    let rows = vec![
        vec![V::Blob(multipatch(&[roof, floor, wall, leaning])), V::Text(Some("box"))],
        vec![V::Blob(multipatch(&walls_only)), V::Text(Some("walls"))],
    ];
    let files = geodatabase(vec![("Buildings", table(9 | 0x8000_0000, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    assert_eq!(ds.geometry_type, GeometryType::Polygon);
    assert_eq!(ds.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["OBJECTID", "name", "z_min", "z_max", "height"]);
    let rows: Vec<&crate::Feature> = ds.features.iter().collect();
    assert_eq!(rows[0].attrs[2..], [Value::Float(400.0), Value::Float(410.0), Value::Float(10.0)]);
    let area = |g: &Option<Geometry>| match g {
        Some(Geometry::Polygon(p)) => p.iter().map(|poly| poly.first().map_or(0.0, |r| signed_area(r).abs() / 2.0)).sum::<f64>(),
        _ => 0.0,
    };
    assert!((area(&rows[0].geometry) - 100.0).abs() < 1e-6, "{:?}", rows[0].geometry);
    assert!((area(&rows[1].geometry) - 50.0).abs() < 1e-6, "the hull of an L of walls: {:?}", rows[1].geometry);
    assert!(report.messages.iter().any(|m| m.contains("footprints")), "{report:?}");
    assert!(report.messages.iter().any(|m| m.contains("1 multipatches with no faces")), "{report:?}");
    assert!(!report.messages.iter().any(|m| m.contains("no footprint")), "every multipatch has one: {report:?}");
    let how = report.messages.iter().find(|m| m.contains("footprints")).map(|m| m.loss);
    assert_eq!(how, Some(Some(crate::loss::LossCode::ApproximatedMultipatch)), "{report:?}");
    // A multipatch table with no rows approximates nothing: how they are drawn is said without a code.
    let files = geodatabase(vec![("Buildings", table(9 | 0x8000_0000, &fields, &[]))]);
    let layers = read_files(&files).unwrap();
    let how = layers[0].1.messages.iter().find(|m| m.contains("footprints")).map(|m| m.loss);
    assert_eq!(how, Some(None), "{:?}", layers[0].1);
    // Nor does one whose only multipatch has no points.
    let files = geodatabase(vec![("Buildings", table(9 | 0x8000_0000, &fields, &[vec![V::Blob(multipatch(&[])), V::Text(Some("none"))]]))]);
    let layers = read_files(&files).unwrap();
    let how = layers[0].1.messages.iter().find(|m| m.contains("footprints")).map(|m| m.loss);
    assert_eq!(how, Some(None), "{:?}", layers[0].1);
}

/// A multipatch whose points outline no area (too few, or a wall standing in a straight line) is
/// kept without geometry, and the reader says so. One with no points has nothing to lose: not counted.
#[test]
fn a_multipatch_without_a_footprint_is_counted() {
    let floor = (2, vec![(0.0, 0.0, 0.0), (0.0, 10.0, 0.0), (10.0, 10.0, 0.0), (10.0, 0.0, 0.0), (0.0, 0.0, 0.0)]);
    let stub = (2, vec![(20.0, 20.0, 0.0), (21.0, 21.0, 0.0)]);
    let wall = (2, vec![(30.0, 30.0, 0.0), (30.0, 30.0, 5.0), (40.0, 30.0, 5.0), (40.0, 30.0, 0.0), (30.0, 30.0, 0.0)]);
    let fields = [F::Oid, F::Shape { z: true, wkt: LONLAT }];
    let rows = vec![
        vec![V::Blob(multipatch(&[floor]))],
        vec![V::Blob(multipatch(&[stub]))],
        vec![V::Blob(multipatch(&[wall]))],
        vec![V::Blob(multipatch(&[]))],
    ];
    let files = geodatabase(vec![("Buildings", table(9 | 0x8000_0000, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    let rows: Vec<&crate::Feature> = ds.features.iter().collect();
    assert_eq!(rows.len(), 4, "all kept");
    assert!(rows[0].geometry.is_some() && rows[1..].iter().all(|f| f.geometry.is_none()), "{rows:?}");
    assert!(report.messages.iter().any(|m| m.contains("2 multipatches have no footprint")), "{report:?}");
}

/// A multipatch whose heights are cut short, or whose table gives no grid for them, keeps its
/// footprint, without heights, and is counted.
#[test]
fn a_multipatch_keeps_its_footprint_without_its_heights() {
    let floor = (2, vec![(0.0, 0.0, 1.0), (0.0, 10.0, 2.0), (10.0, 10.0, 3.0), (10.0, 0.0, 4.0), (0.0, 0.0, 5.0)]);
    let whole = multipatch(&[floor]);
    let no_grid =
        geodatabase(vec![("Buildings", table(9, &[F::Oid, F::Shape { z: false, wkt: LONLAT }], &[vec![V::Blob(whole.clone())]]))]);
    let layers = read_files(&no_grid).unwrap();
    let (ds, report) = &layers[0];
    assert!(ds.features.geometry(0).is_some() && lost_zm(report) == 1, "{:?}", report.messages);
    let made_up = (0..ds.fields.len()).filter(|k| ds.fields[*k].name.starts_with("z_")).any(|k| !ds.value(0, k).is_null());
    assert!(!made_up, "no heights in raw steps");
    let cut = whole[..whole.len() - 1].to_vec();
    let rows = vec![vec![V::Blob(whole)], vec![V::Blob(cut)]];
    let files = geodatabase(vec![("Buildings", table(9 | 0x8000_0000, &[F::Oid, F::Shape { z: true, wkt: LONLAT }], &rows))]);
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    assert!(ds.features.geometry(0).is_some() && ds.features.geometry(0) == ds.features.geometry(1));
    let z_min = ds.fields.iter().position(|f| f.name == "z_min").unwrap();
    assert_eq!([0, 1].map(|k| ds.value(k, z_min).as_f64()), [Some(1.0), None]);
    assert_eq!((lost_zm(report), report.skipped), (1, 0), "{:?}", report.messages);
    assert!(report.messages.says(&format!("Buildings: {}", unread(1))), "{:?}", report.messages);
}

#[test]
fn row_index_with_left_out_blocks() {
    // Rows 1025 and 1026 stored in the one block present (the second of two).
    let mut x = Vec::new();
    for v in [3i32, 1, 2048, 4] {
        x.extend(v.to_le_bytes());
    }
    for i in 0..1024u32 {
        x.extend(
            match i {
                0 => 100u32,
                1 => 0,
                2 => 200,
                _ => 0,
            }
            .to_le_bytes(),
        );
    }
    for v in [1i32, 2, 1, 1] {
        x.extend(v.to_le_bytes());
    }
    x.extend(0b10u32.to_le_bytes());
    assert_eq!(row_offsets(&[], &x).unwrap(), vec![(1025, 100), (1027, 200)]);
    // A version 4 index with missing blocks isn't read here.
    let mut x = Vec::new();
    for v in [4i32, 0, 0, 4] {
        x.extend(v.to_le_bytes());
    }
    x.extend(10i64.to_le_bytes());
    x.extend(30i32.to_le_bytes());
    assert!(matches!(row_offsets(&[], &x), Err(DataError::Unsupported(_))));
}

/// A row index claiming billions of rows in blocks its bitmap leaves out is passed over block by
/// block, not row by row (it hung before).
#[test]
fn a_huge_row_count_with_absent_blocks_is_quick() {
    let mut x = Vec::new();
    for v in [3i32, 0, i32::MAX, 4] {
        x.extend(v.to_le_bytes());
    }
    for v in [1i32, (i32::MAX / 1024) + 1, 0, 1] {
        x.extend(v.to_le_bytes());
    }
    x.extend(0u32.to_le_bytes());
    let start = std::time::Instant::now();
    assert_eq!(row_offsets(&[], &x).unwrap(), Vec::new());
    assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
}

/// One strip of a million points makes no more faces than the cap (each is an allocation).
#[test]
fn a_huge_strip_stops_at_the_face_cap() {
    let strip: Vec<P3> = (0..1_000_000).map(|i| [f64::from(i), f64::from(i % 2), 0.0]).collect();
    let n = strip.len();
    for kind in [0, 1, 6] {
        let (f, truncated) = faces(std::slice::from_ref(&strip), &[kind]);
        assert_eq!((f.len(), truncated), (MAX_FACES, true), "kind {kind}");
    }
    // Later parts get only the room left.
    assert_eq!(faces(&[strip[..10].to_vec(), strip.clone()], &[0, 0]).0.len(), MAX_FACES);
    assert!(n / 3 > MAX_FACES);
    // Within the cap, nothing is left out.
    assert_eq!(faces(&[strip[..10].to_vec()], &[0]), (strip[..10].windows(3).map(|w| vec![w.to_vec()]).collect(), false));
    // A truncated patch is drawn as its points' hull, not as part of its faces.
    let mut budget = MAX_TABLE_FACES;
    let (shape, hull) = footprint(std::slice::from_ref(&strip), &[0], &mut budget);
    assert!(hull == Some(Hull::Unmerged) && shape.is_some());
    assert_eq!(budget, MAX_TABLE_FACES, "nothing was merged");
}

/// A ring with no area (its points on a line) is neither an outer ring nor a hole: no sliver.
#[test]
fn a_ring_with_no_area_is_left_out() {
    let fields = [F::Oid, F::Shape { z: false, wkt: LONLAT }];
    let line = [(0.0, 0.0), (5.0, 0.0), (10.0, 0.0), (0.0, 0.0)];
    let rows = vec![vec![V::Blob(polygon(&line))], vec![V::Blob(polygon(&square(0.0, 0.0, 10.0)))]];
    let files = geodatabase(vec![("Flat", table(4, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    let rows: Vec<&crate::Feature> = ds.features.iter().collect();
    assert!(!matches!(rows.first().and_then(|f| f.geometry.as_ref()), Some(Geometry::Polygon(_))), "{report:?}");
    assert!(matches!(rows.get(1).and_then(|f| f.geometry.as_ref()), Some(Geometry::Polygon(p)) if p.len() == 1));
}

/// A small ring far from the origin keeps its area: products of its coordinates would round it away.
#[test]
fn a_small_ring_far_from_the_origin_has_an_area() {
    let ring: Vec<Coord> =
        [(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)].iter().map(|&(x, y)| Coord::new(1e9 + x, 1e9 + y)).collect();
    assert_eq!(signed_area(&ring), -2.0, "clockwise, twice its area");
}

/// A height that isn't a finite number can't say which way a face looks: the hull stands in, rather
/// than that face going without a word.
#[test]
fn a_multipatch_with_an_infinite_height_is_its_hull() {
    let roof = vec![[0.0, 0.0, 5.0], [10.0, 0.0, f64::INFINITY], [10.0, 10.0, 5.0], [0.0, 10.0, 5.0], [0.0, 0.0, 5.0]];
    let mut budget = 10;
    let (shape, hull) = footprint(std::slice::from_ref(&roof), &[2], &mut budget);
    assert_eq!((hull, budget), (Some(Hull::Unmerged), 10));
    assert!(shape.is_some());
}

/// A table's multipatches merge no more faces than its budget: past it, they are hulls.
#[test]
fn the_face_budget_bounds_a_tables_unions() {
    // A 10 m square roof as a strip of two triangles, and a wall.
    let parts = vec![
        vec![[0.0, 0.0, 5.0], [0.0, 10.0, 5.0], [10.0, 0.0, 5.0], [10.0, 10.0, 5.0]],
        vec![[0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [10.0, 0.0, 5.0], [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
    ];
    let kinds = [0, 2];
    let mut budget = 3;
    let (shape, hull) = footprint(&parts, &kinds, &mut budget);
    assert_eq!((hull, budget), (None, 1), "two faces show and are merged: {shape:?}");
    let (shape, hull) = footprint(&parts, &kinds, &mut budget);
    assert_eq!((hull, budget), (Some(Hull::Unmerged), 1), "past the budget: {shape:?}");
    assert!(shape.is_some());
}

/// Numbers whose bits run past 64 are refused: one decoding to `i64::MIN` panicked when negated.
#[test]
fn numbers_past_64_bits_are_refused() {
    // Sign set, magnitude 2^63: eight continuation bytes reach bit 62, then 0x02.
    let mut b = vec![0xC0];
    b.extend([0x80; 8]);
    b.push(0x02);
    assert_eq!(Cur::new(&b, 0).varint(), None);
    // The largest magnitude still reads.
    let mut b = vec![0xFF];
    b.extend([0xFF; 8]);
    b.push(0x01);
    assert_eq!(Cur::new(&b, 0).varint(), Some(-i64::MAX));
    // Unsigned: bit 63 reads, a bit past it doesn't.
    let mut b = vec![0x80; 9];
    b.push(0x01);
    assert_eq!(Cur::new(&b, 0).varuint(), Some(1 << 63));
    let last = b.len() - 1;
    b[last] = 0x02;
    assert_eq!(Cur::new(&b, 0).varuint(), None);
}

/// A table that can't be opened (too large, not readable) is said by name; the others are read.
#[test]
fn an_unreadable_table_leaves_the_others() {
    let fields = [F::Oid, F::Text("name")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let files = geodatabase(vec![("Good", table(0, &fields, &rows)), ("Huge", table(0, &fields, &rows))]);
    let open = |name: &str| -> Result<Option<Vec<u8>>> {
        if name == "a00000003.gdbtable" {
            return Err(DataError::Unsupported(format!("{name} is too large to read here")));
        }
        Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone()))
    };
    let read = read("test", &open, None).unwrap();
    assert_eq!(read.layers.iter().map(|(d, _)| d.name.as_str()).collect::<Vec<_>>(), ["Good"]);
    assert_eq!(read.unread.len(), 1);
    assert_eq!(read.unread[0].0, "Huge");
    assert!(read.unread[0].1.contains("too large"), "{:?}", read.unread);
}

/// A table the catalog lists whose files are missing is said by name, not passed over.
#[test]
fn a_table_with_missing_files_is_said() {
    let fields = [F::Oid, F::Text("name")];
    let rows = vec![vec![V::Text(Some("a"))]];
    let mut files = geodatabase(vec![("Good", table(0, &fields, &rows)), ("Gone", table(0, &fields, &rows))]);
    files.retain(|(n, _)| n != "a00000003.gdbtablx");
    let open = |name: &str| -> Result<Option<Vec<u8>>> { Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())) };
    let read = read("test", &open, None).unwrap();
    assert_eq!(read.layers.len(), 1);
    assert_eq!(read.unread.len(), 1, "{:?}", read.unread);
    assert_eq!(read.unread[0].0, "Gone");
    assert_eq!(read.unread[0].1, "its file a00000003.gdbtablx is missing");
}

/// A feature whose coordinates its coordinate system can't place is kept as the file holds it, and
/// said (#2032 C2f-4b).
#[test]
fn coordinates_that_cant_be_converted_are_said() {
    const LAEA: &str = r#"PROJCS["ETRS89 / LAEA Europe",GEOGCS["ETRS89",DATUM["European_Terrestrial_Reference_System_1989",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Lambert_Azimuthal_Equal_Area"],PARAMETER["latitude_of_center",52],PARAMETER["longitude_of_center",10],PARAMETER["false_easting",4321000],PARAMETER["false_northing",3210000],UNIT["metre",1],AUTHORITY["EPSG","3035"]]"#;
    let fields = [F::Oid, F::Shape { z: false, wkt: LAEA }, F::Text("name")];
    let rows = vec![
        vec![V::Blob(polygon(&square(4_321_000.0, 3_210_000.0, 10.0))), V::Text(Some("in"))],
        // Far past the far side of the Earth.
        vec![V::Blob(polygon(&square(9e8, 9e8, 10.0))), V::Text(Some("out"))],
    ];
    let files = geodatabase(vec![("T", table(4, &fields, &rows))]);
    let layers = read_files(&files).unwrap();
    let (ds, report) = &layers[0];
    let rows: Vec<&crate::Feature> = ds.features.iter().collect();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].geometry.is_some() && rows[1].geometry.is_some(), "{:?}", rows[1].geometry);
    assert!(!ds.crs_incomplete);
    assert!(
        report
            .messages
            .iter()
            .any(|m| m.starts_with("T: one of the features has a place in EPSG:3035 that can't be given in longitude/latitude")
                && m.loss == Some(crate::loss::LossCode::DroppedGeometry)),
        "{report:?}"
    );
    // Clean input: every feature places, so there is no such notice.
    let placed = vec![vec![V::Blob(polygon(&square(4_321_000.0, 3_210_000.0, 10.0))), V::Text(Some("in"))]];
    let files = geodatabase(vec![("T", table(4, &fields, &placed))]);
    let layers = read_files(&files).unwrap();
    assert!(layers[0].1.messages.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedGeometry)), "{:?}", layers[0].1);
    // None of them placed: the system doesn't seem to be theirs, which Define Projection can set.
    let all_out = vec![vec![V::Blob(polygon(&square(9e8, 9e8, 10.0))), V::Text(Some("out"))]];
    let files = geodatabase(vec![("T", table(4, &fields, &all_out))]);
    let layers = read_files(&files).unwrap();
    assert!(
        layers[0].1.messages.iter().any(|m| m.starts_with("T: none of the features has a place")
            && m.contains("Define Projection can set the right one")
            && m.loss == Some(crate::loss::LossCode::DroppedGeometry)),
        "{:?}",
        layers[0].1
    );
}

#[test]
fn compressed_tables_and_unknown_files_are_said() {
    let (t, x) = table(
        0,
        &[F::Oid, F::Text("Name"), F::Int("FileFormat")],
        &[vec![V::Text(Some("GDB_SystemCatalog")), V::Int(Some(0))], vec![V::Text(Some("Packed")), V::Int(Some(1))]],
    );
    let files = vec![("a00000001.gdbtable".to_string(), t), ("a00000001.gdbtablx".to_string(), x)];
    assert!(matches!(read_files(&files), Err(DataError::Unsupported(m)) if m.contains("compressed")));
    assert!(matches!(read_files(&[]), Err(DataError::Format(m)) if m.contains("not a File Geodatabase")));
}

/// Damaged files are refused or read in part, never a panic.
#[test]
fn hostile_bytes_never_panic() {
    let fields = [F::Oid, F::Shape { z: true, wkt: LONLAT }, F::Text("name"), F::Int("count")];
    let rows = vec![
        vec![V::Blob(multipatch(&[(0, vec![(0.0, 0.0, 1.0), (0.0, 5.0, 1.0), (5.0, 0.0, 2.0)])])), V::Text(Some("a")), V::Int(Some(1))],
        vec![V::Blob(polygon(&square(1.0, 1.0, 3.0))), V::Text(None), V::Int(Some(2))],
    ];
    let files = geodatabase(vec![("T", table(9 | 0x8000_0000, &fields, &rows))]);
    assert!(read_files(&files).is_ok());
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..3000 {
        let mut damaged = files.clone();
        let which = (next() % damaged.len() as u64) as usize;
        let bytes = &mut damaged[which].1;
        match next() % 3 {
            // Flipped bytes.
            0 => {
                for _ in 0..1 + next() % 8 {
                    let at = (next() % bytes.len().max(1) as u64) as usize;
                    if let Some(b) = bytes.get_mut(at) {
                        *b = next() as u8;
                    }
                }
            }
            // Cut short.
            1 => bytes.truncate((next() % (bytes.len() as u64 + 1)) as usize),
            // Counts and sizes at their extremes.
            _ => {
                let at = (next() % bytes.len().max(1) as u64) as usize;
                for (k, b) in [0xFFu8, 0xFF, 0xFF, 0x7F].into_iter().enumerate() {
                    if let Some(x) = bytes.get_mut(at + k) {
                        *x = b;
                    }
                }
            }
        }
        let _ = read_files(&damaged);
    }
}

/// A geodatabase GDAL writes (when GDAL is installed), read back without it: points with typed
/// fields, and a TIN, which GDAL stores as a multipatch (a triangle fan).
#[test]
fn reads_what_gdal_writes_when_gdal_is_installed() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rustgis-filegdb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gdb = dir.join("written.gdb");
    let run = |args: &[&str]| {
        let ok = std::process::Command::new("ogr2ogr").args(args).status().is_ok_and(|s| s.success());
        assert!(ok, "ogr2ogr {args:?}");
    };
    let points = dir.join("points.csv");
    std::fs::write(&points, "WKT,name,count,height,day\n\"POINT (8.5 47.4)\",Zürich,3,1.5,2024-05-06\n\"POINT (7.4 46.9)\",,,,\n").unwrap();
    let tins = dir.join("tins.csv");
    std::fs::write(
        &tins,
        "WKT,name\n\"TIN Z (((0 0 400,0 10 400,10 10 400,0 0 400)),((0 0 400,10 10 400,10 0 400,0 0 400)),((0 0 400,10 0 400,10 0 410,0 0 400)))\",block\n",
    )
    .unwrap();
    let (gdb_s, points_s, tins_s) = (gdb.display().to_string(), points.display().to_string(), tins.display().to_string());
    run(&["-f", "OpenFileGDB", "-a_srs", "EPSG:4326", "-nlt", "POINT", "-nln", "places", "-oo", "AUTODETECT_TYPE=YES", &gdb_s, &points_s]);
    run(&["-f", "OpenFileGDB", "-update", "-a_srs", "EPSG:2056", "-nlt", "GEOMETRYCOLLECTIONZ", "-nln", "blocks", &gdb_s, &tins_s]);
    assert!(is_geodatabase(&gdb));
    assert_eq!(names(&gdb), ["places", "blocks"]);
    let read = read_dir(&gdb, None).unwrap().layers;
    let (places, report) = &read[0];
    assert_eq!(report.skipped, 0, "{report:?}");
    let rows: Vec<&crate::Feature> = places.features.iter().collect();
    assert_eq!(rows.len(), 2);
    assert!(
        matches!(rows[0].geometry, Some(Geometry::Point(c)) if (c.x - 8.5).abs() < 1e-7 && (c.y - 47.4).abs() < 1e-7),
        "{:?}",
        rows[0].geometry
    );
    let at = |n: &str| places.field_index(n).unwrap();
    assert_eq!(rows[0].attrs[at("name")], Value::Text("Zürich".into()));
    assert_eq!(rows[0].attrs[at("count")], Value::Int(3));
    assert_eq!(rows[0].attrs[at("height")], Value::Float(1.5));
    // GDAL's CSV autodetect makes the date an ESRI `Date` field, which is read as a native date
    // and time (midnight here), as every FileGDB date is (#1894).
    assert!(matches!(&rows[0].attrs[at("day")], Value::DateTime(d) if d.to_string() == "2024-05-06T00:00:00"), "{:?}", rows[0].attrs);
    assert_eq!(rows[1].attrs[at("count")], Value::Null);
    let (blocks, _) = &read[1];
    assert_eq!(blocks.crs, Some(Crs::Epsg(2056)), "the coordinate system, by its code");
    let block = blocks.features.iter().next().unwrap();
    let z = |n: &str| block.attrs[blocks.field_index(n).unwrap()].clone();
    assert_eq!((z("z_min"), z("z_max"), z("height")), (Value::Float(400.0), Value::Float(410.0), Value::Float(10.0)));
    assert!(matches!(&block.geometry, Some(Geometry::Polygon(p)) if p.len() == 1), "{:?}", block.geometry);
    // One layer by name, ignoring case.
    assert_eq!(read_dir(&gdb, Some("BLOCKS")).unwrap().layers.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another body's system in a File Geodatabase or an ArcGIS page (Mars, IAU 2015) is read as its
/// longitude/latitude with one notice, refused when it can't be converted, and an Earth system
/// that can't be converted is read as longitude/latitude, as before.
#[test]
fn planetary_systems_are_said_or_refused() {
    let gcs = r#"GEOGCS["GCS_Mars_2015_-_Sphere_Ocentric",DATUM["D_Mars_2015_-_Sphere",SPHEROID["Mars_2015_-_Sphere",3396190.0,0.0]],PRIMEM["Reference_Meridian",0.0],UNIT["Degree",0.0174532925199433]]"#;
    // A method no one knows (Bonne is read, as PROJ 9.8.1 reads it, on any body).
    let unread = |gcs: &str| {
        format!(
            r#"PROJCS["Unheard_Of",{gcs},PROJECTION["Unheard_Of"],PARAMETER["Central_Meridian",0.0],PARAMETER["Standard_Parallel_1",30.0],UNIT["Meter",1.0]]"#
        )
    };
    let body = |m: &String| m.contains("belongs to another body than the Earth");
    let mut report = ReadReport::default();
    let (crs, t) = esri_crs(None, Some(gcs), &mut report).unwrap();
    assert!(crs.is_some_and(Crs::is_planetary) && t.is_some());
    assert_eq!(report.messages.iter().filter(|m| body(&m.text)).count(), 1, "{:?}", report.messages);
    let e = esri_crs(None, Some(&unread(gcs)), &mut ReadReport::default()).err().unwrap().to_string();
    assert!(e.contains("belongs to another body than the Earth") && e.contains("Unheard_Of"), "{e}");
    let earth = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    let mut report = ReadReport::default();
    let (crs, t) = esri_crs(None, Some(&unread(earth)), &mut report).unwrap();
    assert!(crs.is_none() && t.is_none());
    assert!(
        report.messages.iter().any(|m| m.contains("Unheard_Of")) && !report.messages.iter().any(|m| body(&m.text)),
        "{:?}",
        report.messages
    );
}

/// A vertical system after the WKT's own (#4785), or a compound system's (#4859), is said as not
/// kept, whether the code or the WKT places the layer; without one, nothing is said.
#[test]
fn a_vertical_system_after_the_wkts_own_is_said() {
    let esri_bng = r#"PROJCS["British_National_Grid",GEOGCS["GCS_OSGB_1936",DATUM["D_OSGB_1936",SPHEROID["Airy_1830",6377563.396,299.3249646]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",400000.0],PARAMETER["False_Northing",-100000.0],PARAMETER["Central_Meridian",-2.0],PARAMETER["Scale_Factor",0.9996012717],PARAMETER["Latitude_Of_Origin",49.0],UNIT["Meter",1.0]]"#;
    let heights = format!(
        r#"{esri_bng},VERTCS["Newlyn",VDATUM["Ordnance_Datum_Newlyn"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#
    );
    let compound = format!(
        r#"COMPD_CS["British_National_Grid + Newlyn",{esri_bng},VERT_CS["Newlyn",VERT_DATUM["Ordnance_Datum_Newlyn",2005],UNIT["Meter",1.0]]]"#
    );
    for code in [Some(27700), None] {
        for (wkt, said) in [(heights.as_str(), 1), (compound.as_str(), 1), (esri_bng, 0)] {
            let mut report = ReadReport::default();
            let (crs, t) = esri_crs(code, Some(wkt), &mut report).unwrap();
            assert!(crs.is_some() && t.is_some(), "{code:?}: {crs:?}");
            let dropped: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
            assert_eq!(dropped.len(), said, "{code:?}: {:?}", report.messages);
            assert!(dropped.iter().all(|n| n.text.contains("'Newlyn'")), "{dropped:?}");
        }
    }
}

/// #1677: an EPSG code is used as a `.prj`'s own `AUTHORITY` is: when the WKT gives no shift to WGS
/// 84, as Esri's doesn't, or the code's own. Another shift is read from the WKT. An Esri code is
/// used whatever shift its WKT gives, and another shift is said to be set aside. Neither kind of code, both the Earth's, is used for another
/// body's WKT.
#[test]
fn a_code_gives_way_to_its_wkts_shift_or_body() {
    let bng = crate::raster::wkt::tests::bng_wkt1();
    let own = "TOWGS84[446.448,-125.157,542.06,0.15,0.247,0.842,-20.489]";
    let other = bng.replace(own, "TOWGS84[375,-111,431,0,0,0,0]");
    assert_ne!(other, bng);
    let esri_bng = r#"PROJCS["British_National_Grid",GEOGCS["GCS_OSGB_1936",DATUM["D_OSGB_1936",SPHEROID["Airy_1830",6377563.396,299.3249646]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",400000.0],PARAMETER["False_Northing",-100000.0],PARAMETER["Central_Meridian",-2.0],PARAMETER["Scale_Factor",0.9996012717],PARAMETER["Latitude_Of_Origin",49.0],UNIT["Meter",1.0]]"#;
    for wkt in [esri_bng, &bng] {
        let mut report = ReadReport::default();
        let (crs, t) = esri_crs(Some(27700), Some(wkt), &mut report).unwrap();
        assert_eq!(crs, Some(Crs::Epsg(27700)));
        assert!(t.is_some() && report.messages.is_empty(), "{:?}", report.messages);
    }
    let mut report = ReadReport::default();
    let (crs, t) = esri_crs(Some(27700), Some(&other), &mut report).unwrap();
    assert_eq!(crs, crate::raster::wkt::crs_from_wkt(&other).ok());
    assert!(crs.is_some_and(|c| c.custom_def().is_some_and(|d| d.proj4.contains("+towgs84=375,-111,431"))), "{crs:?}");
    assert!(t.is_some() && report.messages.is_empty(), "{:?}", report.messages);
    // A shift of zero where the code has one is the WKT's, said.
    let mut report = ReadReport::default();
    let (crs, _) = esri_crs(Some(27700), Some(&bng.replace(own, "TOWGS84[0,0,0,0,0,0,0]")), &mut report).unwrap();
    assert!(matches!(crs, Some(Crs::Custom(_))), "{crs:?}");
    assert_eq!(
        report.messages,
        ["coordinate system: the file gives a shift of zero to WGS 84, which is used in place of EPSG:27700's transformation"]
    );
    // A WKT bound to a system whose shift to WGS 84 isn't known (NAD 27's is a grid) can't be
    // read: the code, and the WKT's shift is said to be set aside.
    let nad27 = r#"GEOGCS["NAD27",DATUM["North_American_Datum_1927",SPHEROID["Clarke 1866",6378206.4,294.978698213898]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4267"]]"#;
    let unknown = crate::raster::wkt::tests::bound_crs(&bng, nad27, &[375.0, -111.0, 431.0]);
    let mut report = ReadReport::default();
    let (crs, t) = esri_crs(Some(27700), Some(&unknown), &mut report).unwrap();
    assert_eq!(crs, Some(Crs::Epsg(27700)));
    assert!(t.is_some());
    assert_eq!(
        report.messages,
        [crate::loss::Note::loss(
            crate::loss::LossCode::ApproximatedTransformation,
            "coordinate system: the file's own shift to WGS 84 is set aside for EPSG:27700's, because the shift from NAD27 to WGS 84 isn't known"
        )]
    );
    // An Esri code (South America Albers) with a WKT giving another shift: the code, and the
    // WKT's shift is said to be set aside. With no shift, or the code's own, nothing is said.
    let albers = crs_of_code(102033).unwrap();
    let shifted = r#"PROJCS["South_America_Albers_Equal_Area_Conic",GEOGCS["GCS_South_American_1969",DATUM["D_South_American_1969",SPHEROID["GRS_1967_Truncated",6378160.0,298.25],TOWGS84[1,2,3,0,0,0,0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-60.0],PARAMETER["Standard_Parallel_1",-5.0],PARAMETER["Standard_Parallel_2",-42.0],PARAMETER["Latitude_Of_Origin",-32.0],UNIT["Meter",1.0]]"#;
    let set_aside = "coordinate system: the file's own shift to WGS 84 is set aside for ESRI:102033's, because ArcGIS keeps transformations apart from the system";
    for (wkt, said) in [
        (shifted.to_string(), Some(set_aside)),
        (shifted.replace("TOWGS84[1,2,3,0,0,0,0]", "TOWGS84[0,0,0]"), Some(set_aside)),
        // A bound system's transformation, even one that can't be read.
        (crate::raster::wkt::tests::bound_crs(&shifted.replace(",TOWGS84[1,2,3,0,0,0,0]", ""), nad27, &[1.0, 2.0, 3.0]), Some(set_aside)),
        (shifted.replace(",TOWGS84[1,2,3,0,0,0,0]", ""), None),
        (shifted.replace("TOWGS84[1,2,3,0,0,0,0]", "TOWGS84[-57,1,-41,0,0,0,0]"), None),
    ] {
        let mut report = ReadReport::default();
        assert_eq!(esri_crs(Some(102033), Some(&wkt), &mut report).unwrap().0, Some(albers), "{wkt}");
        assert_eq!(
            report.messages,
            Vec::from_iter(said.map(|s| crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, s))),
            "{wkt}"
        );
    }
    // A code whose datum is taken for WGS 84 (USA Contiguous Albers, on NAD 83) has no shift: the
    // WKT's is said to be left out, and a shift of zero is the code's own.
    let usa = r#"PROJCS["USA_Contiguous_Albers_Equal_Area_Conic",GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137.0,298.257222101],TOWGS84[0,0,0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-96.0],PARAMETER["Standard_Parallel_1",29.5],PARAMETER["Standard_Parallel_2",45.5],PARAMETER["Latitude_Of_Origin",37.5],UNIT["Meter",1.0]]"#;
    for (wkt, said) in [
        (usa.to_string(), None),
        (
            usa.replace("TOWGS84[0,0,0]", "TOWGS84[1,2,3]"),
            Some(
                "coordinate system: the file's own shift to WGS 84 is set aside, because ArcGIS keeps transformations apart from the system, and ESRI:102003 is read without it, so positions may be off by as much as that shift",
            ),
        ),
    ] {
        let mut report = ReadReport::default();
        assert_eq!(esri_crs(Some(102003), Some(&wkt), &mut report).unwrap().0, crs_of_code(102003), "{wkt}");
        assert_eq!(
            report.messages,
            Vec::from_iter(said.map(|s| crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, s))),
            "{wkt}"
        );
    }
    // On a sphere, a code without a shift changes no datum, not even the ellipsoid, which any shift
    // would: the notice says the ellipsoid, and the shift when it isn't zero, also one that can't be
    // read.
    let mollweide = r#"PROJCS["Sphere_Mollweide",GEOGCS["GCS_Sphere",DATUM["D_Sphere",SPHEROID["Sphere",6371000.0,0.0],TOWGS84[0,0,0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mollweide"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],UNIT["Meter",1.0]]"#;
    let mut report = ReadReport::default();
    assert_eq!(esri_crs(Some(53009), Some(mollweide), &mut report).unwrap().0, crs_of_code(53009));
    assert_eq!(
        report.messages,
        [crate::loss::Note::loss(
            crate::loss::LossCode::ApproximatedTransformation,
            "coordinate system: the file's shift of zero to WGS 84 is set aside, because ArcGIS keeps transformations apart from the system, and ESRI:53009 is read on its own ellipsoid without it, so positions may be off by the difference between that ellipsoid and WGS 84's"
        )]
    );
    let unshifted_mollweide = mollweide.replace(",TOWGS84[0,0,0]", "");
    for wkt in [
        mollweide.replace("TOWGS84[0,0,0]", "TOWGS84[1,2,3]"),
        crate::raster::wkt::tests::bound_crs(&unshifted_mollweide, nad27, &[1.0, 2.0, 3.0]),
    ] {
        let mut report = ReadReport::default();
        assert_eq!(esri_crs(Some(53009), Some(&wkt), &mut report).unwrap().0, crs_of_code(53009), "{wkt}");
        assert_eq!(
            report.messages,
            [crate::loss::Note::loss(
                crate::loss::LossCode::ApproximatedTransformation,
                "coordinate system: the file's own shift to WGS 84 is set aside, because ArcGIS keeps transformations apart from the system, and ESRI:53009 is read on its own ellipsoid without it, so positions may be off by as much as that shift and the difference between that ellipsoid and WGS 84's"
            )],
            "{wkt}"
        );
    }
    let mut report = ReadReport::default();
    esri_crs(Some(53009), Some(&unshifted_mollweide), &mut report).unwrap();
    assert!(report.messages.is_empty(), "{:?}", report.messages);
    // Esri's Web Mercator code is EPSG's too, whose shift is none: a shift of zero is its own.
    let web_mercator = r#"PROJCS["WGS_1984_Web_Mercator_Auxiliary_Sphere",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563],TOWGS84[0,0,0,0,0,0,0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mercator_Auxiliary_Sphere"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],PARAMETER["Standard_Parallel_1",0.0],PARAMETER["Auxiliary_Sphere_Type",0.0],UNIT["Meter",1.0]]"#;
    assert!(crate::raster::crs::esri_proj4(102100).is_some());
    let mut report = ReadReport::default();
    assert_eq!(esri_crs(Some(102100), Some(web_mercator), &mut report).unwrap().0, Some(Crs::WebMercator));
    assert!(report.messages.is_empty(), "{:?}", report.messages);
    // Mars, under an EPSG code and an Esri one: read as Mars, said, or refused.
    let mars = r#"GEOGCS["GCS_Mars_2015_-_Sphere_Ocentric",DATUM["D_Mars_2015_-_Sphere",SPHEROID["Mars_2015_-_Sphere",3396190.0,0.0]],PRIMEM["Reference_Meridian",0.0],UNIT["Degree",0.0174532925199433]]"#;
    let body = |m: &String| m.contains("belongs to another body than the Earth");
    for code in [4326, 102033] {
        let mut report = ReadReport::default();
        let (crs, _) = esri_crs(Some(code), Some(mars), &mut report).unwrap();
        assert!(crs.is_some_and(Crs::is_planetary), "{code}: {crs:?}");
        assert_eq!(report.messages.iter().filter(|m| body(&m.text)).count(), 1, "{code}: {:?}", report.messages);
        // A method no one knows (Bonne is read, as PROJ 9.8.1 reads it).
        let unread = format!(
            r#"PROJCS["Unheard_Of",{mars},PROJECTION["Unheard_Of"],PARAMETER["Central_Meridian",0.0],PARAMETER["Standard_Parallel_1",30.0],UNIT["Meter",1.0]]"#
        );
        let e = esri_crs(Some(code), Some(&unread), &mut ReadReport::default()).err().unwrap().to_string();
        assert!(e.contains("belongs to another body than the Earth") && e.contains("Unheard_Of"), "{code}: {e}");
    }
}

/// #1678: a grid shift the WKT gives (a WKT2 `BOUNDCRS`'s NTv2 file, or GDAL's WKT1
/// `PROJ4_GRIDS`) isn't applied when the code is read, for an EPSG code, longitude/latitude's and
/// an Esri one alike, and is said once, with the code's own shift used in its place when it has
/// one. Without the grid nothing is said. (An EPSG code without a shift of its own, such as
/// NAD 27's, gives way to the WKT, whose grid `read_wkt` says.)
#[test]
fn a_code_says_a_grid_its_wkt_gives() {
    use crate::raster::wkt::tests::BOUND_BY_A_GRID;
    use crate::source::tests::{ED50_UTM31, ed50_utm31_bound};
    let conus = "coordinate system: the definition's NTv2 transformation to WGS 84 (conus) isn't applied; ESRI:102033's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two";
    let spain = "coordinate system: the definition's NTv2 transformation to WGS 84 (SPED2ETV2.gsb) isn't applied; EPSG:23031's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two";
    let ntv2 = "coordinate system: the definition's grid shift (ntv2_0.gsb) isn't applied; ESRI:102033's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two";
    let unshifted =
        "coordinate system: the definition's grid shift (ntv2_0.gsb) isn't applied, so positions may be off by as much as that shift";
    // South America Albers (an Esri code), plain and with GDAL's WKT1 grid on its datum; with a
    // Helmert shift beside the grid only the grid is said.
    let albers = r#"PROJCS["South_America_Albers_Equal_Area_Conic",GEOGCS["GCS_South_American_1969",DATUM["D_South_American_1969",SPHEROID["GRS_1967_Truncated",6378160.0,298.25]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-60.0],PARAMETER["Standard_Parallel_1",-5.0],PARAMETER["Standard_Parallel_2",-42.0],PARAMETER["Latitude_Of_Origin",-32.0],UNIT["Meter",1.0]]"#;
    let gridded = albers.replace("298.25]]", r#"298.25],EXTENSION["PROJ4_GRIDS","ntv2_0.gsb"]]"#);
    let both = albers.replace("298.25]]", r#"298.25],TOWGS84[1,2,3,0,0,0,0],EXTENSION["PROJ4_GRIDS","ntv2_0.gsb"]]"#);
    assert!(gridded != albers && both != albers);
    // USA Contiguous Albers (an Esri code on NAD 83, without a shift of its own) and
    // longitude/latitude (EPSG:4326) with a grid on their datum.
    let usa = r#"PROJCS["USA_Contiguous_Albers_Equal_Area_Conic",GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-96.0],PARAMETER["Standard_Parallel_1",29.5],PARAMETER["Standard_Parallel_2",45.5],PARAMETER["Latitude_Of_Origin",37.5],UNIT["Meter",1.0]]"#;
    let usa_gridded = usa.replace("298.257222101]]", r#"298.257222101],EXTENSION["PROJ4_GRIDS","ntv2_0.gsb"]]"#);
    let wgs84 = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    let wgs84_gridded = wgs84.replace("298.257223563]]", r#"298.257223563],EXTENSION["PROJ4_GRIDS","ntv2_0.gsb"]]"#);
    assert!(usa_gridded != usa && wgs84_gridded != wgs84);
    for (code, wkt, said) in [
        // ED50 / UTM zone 31N, an EPSG code with a Helmert shift of its own, bound by Spain's
        // grid from ED50.
        (23031, ed50_utm31_bound().as_str(), Some(spain)),
        (23031, ED50_UTM31, None),
        (102033, BOUND_BY_A_GRID, Some(conus)),
        (102033, gridded.as_str(), Some(ntv2)),
        (102033, both.as_str(), Some(ntv2)),
        (102033, albers, None),
        (102003, usa_gridded.as_str(), Some(unshifted)),
        (102003, usa, None),
        (4326, wgs84_gridded.as_str(), Some(unshifted)),
        (4326, wgs84, None),
    ] {
        let mut report = ReadReport::default();
        // Longitude/latitude is `None`.
        let read = crs_of_code(code).filter(|c| *c != Crs::LonLat);
        assert_eq!(esri_crs(Some(code), Some(wkt), &mut report).unwrap().0, read, "{code} {wkt}");
        // Coded, so `--strict`, Python and MCP see it.
        assert_eq!(
            report.messages,
            Vec::from_iter(said.map(|s| crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, s))),
            "{code} {wkt}"
        );
    }
}

/// #1486: the projected placement cases, as a feature class's WKT. (A File Geodatabase holds Esri
/// WKT1, which has no bound systems.)
#[test]
fn placement_cases_are_placed() {
    for PlacementCase { what, wkt, xy, lonlat } in placement_cases() {
        if !wkt.starts_with("PROJCS[") {
            continue;
        }
        // `F::Shape` takes a `&'static str`, as its other uses are constants: the few cases' text
        // is leaked for the test's run.
        let fields = [F::Oid, F::Shape { z: false, wkt: wkt.leak() }];
        let rows = vec![vec![V::Blob(polygon(&square(xy.x, xy.y, 1.0)))]];
        let files = geodatabase(vec![("T", table(4, &fields, &rows))]);
        let layers = read_files(&files).unwrap();
        let (ds, report) = &layers[0];
        assert!(report.messages.is_empty(), "{what}: {:?}", report.messages);
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Polygon(p)) = &ds.features[0].geometry else { panic!("{what}: {:?}", ds.features[0].geometry) };
        // The corner at the point (stored to the millimetre) is within a centimetre of it.
        let off = p[0][0].iter().map(|c| metres_apart(*c, lonlat)).fold(f64::INFINITY, f64::min);
        assert!(off < 0.01, "{what}: {off} m off");
    }
}

/// All four FileGDB temporal wire kinds go through the table reader, including a stored invalid
/// date and a true null. Local times and explicit offsets retain different semantics.
#[test]
fn filegdb_temporal_fields_keep_days_offsets_and_null_notices() {
    let fields = [F::Date("day", 14), F::Date("local", 5), F::Date("offset", 16), F::Date("clock", 15)];
    let (t, x) = table(
        0,
        &fields,
        &[
            vec![
                V::Date(Some((36_526.0, None))),
                V::Date(Some((36_526.5, None))),
                V::Date(Some((36_526.5, Some(-300)))),
                V::Date(Some((0.5, None))),
            ],
            vec![V::Date(Some((f64::NAN, None))), V::Date(None), V::Date(None), V::Date(None)],
        ],
    );
    let (ds, report) = read_table("dates", &t, &x, None, None).unwrap().unwrap();
    assert_eq!(
        ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>(),
        [FieldType::Date, FieldType::DateTime, FieldType::DateTime, FieldType::Text]
    );
    assert_eq!(
        ds.features[0].attrs.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["2000-01-01", "2000-01-01T12:00:00", "2000-01-01T12:00:00-05:00", "12:00:00"]
    );
    assert!(report.unread_dates.unwrap().starts_with("1 value"));
    assert!(ds.features[1].attrs.iter().all(Value::is_null));
    assert_eq!(gdb_datetime(25_569.5, None).0.to_string(), "1970-01-01T12:00:00");
    assert!(gdb_datetime(25_569.0, Some(i16::MIN)).0.is_null());
    assert!(gdb_datetime(1e100, None).0.is_null());
    // A date-only field rejects a time, including one that would round to the next midnight.
    let midnight = 20_001.0_f64;
    for (serial, valid) in [(midnight, true), (midnight.next_down(), false), (45_000.0 + 0.123_456_789 / 86_400.0, false)] {
        let (t, x) = table(0, &[F::Date("day", 14)], &[vec![V::Date(Some((serial, None)))]]);
        let (ds, report) = read_table("dates", &t, &x, None, None).unwrap().unwrap();
        assert_eq!(ds.value(0, 0).is_null(), !valid, "{serial}: {:?}", ds.value(0, 0));
        assert_eq!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedValue)), !valid, "{report:?}");
        assert!(report.rounded_dates.is_none(), "{report:?}");
    }
    // Exercise the reader/report boundary as well as the shared serial helper. 45000.1 isn't
    // 45000.1 in binary, but it is the f64 02:24:00 makes, so nothing finer was lost (#1894);
    // a File Geodatabase stores a binary double, so 45000.123456789, which isn't the f64 nearest
    // any microsecond, held more than one (a workbook's 15 digits of text would be excused);
    // serials holding more than the microsecond are rounded and said.
    for (serial, rounded) in [
        (45_000.5, false),
        (45_000.1, false),
        (1.0 + 0.123_456_789 / 86_400.0, true),
        (45_000.123_456_789, true),
        (45_000.0 + 0.123_456_789 / 86_400.0, true),
    ] {
        let (t, x) = table(0, &[F::Date("moment", 5)], &[vec![V::Date(Some((serial, None)))]]);
        let (_, report) = read_table("dates", &t, &x, None, None).unwrap().unwrap();
        let notices: Vec<_> = report.messages.iter().filter(|n| n.contains("rounded to the microsecond")).collect();
        assert_eq!(notices.len(), usize::from(rounded), "{serial}: {report:?}");
        assert_eq!(report.rounded_dates.is_some(), rounded, "{serial}");
        if rounded {
            assert_eq!(
                notices[0].as_str(),
                "dates: 1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'moment'"
            );
            assert_eq!(notices[0].loss, Some(crate::loss::LossCode::ChangedRounded));
        }
    }
}

#[test]
fn duplicate_row_offsets_are_refused() {
    let (t, mut x) = table(0, &[F::Oid, F::Text("name")], &[vec![V::Text(Some("a"))], vec![V::Text(Some("b"))]]);
    // Row index entries start at byte 16 with width 4; copy row 0's offset into row 1's slot.
    let first_offset: [u8; 4] = x[16..20].try_into().unwrap();
    x[20..24].copy_from_slice(&first_offset);
    let err = row_offsets(&[], &x).unwrap_err().to_string();
    assert!(err.contains("duplicate row offset"), "{err}");
    assert!(read_table("dup", &t, &x, None, None).is_err());
}

/// Rows nested in one another, each a text value over the rest, are refused before any is read: a
/// file of a megabyte would take gigabytes. Rows apart, in any order, aren't.
#[test]
fn rows_that_overlap_are_refused() {
    const LONG: &str = "a text long enough to hold the start of another row and the rest of the table after it, so that a reader that \
        took each row where the index says would read the end of it once for every row that starts in it, and so on";
    let (mut t, mut x) = table(0, &[F::Oid, F::Text("name")], &[vec![V::Text(Some(LONG))], vec![V::Text(Some("b"))]]);
    let at = |x: &[u8], i: usize| u32::from_le_bytes(x[16 + 4 * i..20 + 4 * i].try_into().unwrap());
    let (first, second) = (at(&x, 0), at(&x, 1));
    x[16..20].copy_from_slice(&second.to_le_bytes());
    x[20..24].copy_from_slice(&first.to_le_bytes());
    assert_eq!(row_offsets(&t, &x).unwrap().len(), 2, "either order");
    // The second row in the first one's text, as long as the rest of it.
    let inner = first + 100;
    let rest = t.len() as u32 - inner - 4;
    t[inner as usize..inner as usize + 4].copy_from_slice(&rest.to_le_bytes());
    x[16..20].copy_from_slice(&first.to_le_bytes());
    x[20..24].copy_from_slice(&inner.to_le_bytes());
    let err = row_offsets(&t, &x).unwrap_err().to_string();
    assert!(err.contains("overlap"), "{err}");
    assert!(read_table("nested", &t, &x, None, None).is_err());
}

#[test]
fn non_finite_coordinates_are_rejected() {
    let tiny_scale = GeomDef { wkt: String::new(), x0: 0.0, y0: 0.0, xy_scale: 1e-308, z: None, m: None, wkt_unreadable: 0 };
    // Point (code 1): vx = 2, vy = 2 -> (1.0 / 1e-308) is finite; vx = 1000 -> 999 / 1e-308 = inf.
    let mut pt = varuint(1);
    pt.extend(varuint(1000));
    pt.extend(varuint(2));
    assert!(decode_geometry(&pt, &tiny_scale, &mut 100).is_err());

    // Polyline (code 3): 2 points, 1 part, bbox(4 varuints), delta (1000, 0) overflows to inf.
    let mut line = varuint(3);
    line.extend(varuint(2));
    line.extend(varuint(1));
    for _ in 0..4 {
        line.extend(varuint(0));
    }
    line.extend(varint(1000));
    line.extend(varint(0));
    line.extend(varint(0));
    line.extend(varint(0));
    assert!(decode_geometry(&line, &tiny_scale, &mut 100).is_err());

    // End-to-end through `read_table`: lossy input emits a DroppedGeometry notice; clean input emits none.
    let (mut t, x) = table(1, &[F::Oid, F::Shape { z: false, wkt: "" }], &[vec![V::Blob(pt.clone())]]);
    let scale_bytes = 1000.0f64.to_le_bytes();
    let pos = t.windows(8).position(|w| w == scale_bytes).expect("xy_scale in shape field header");
    t[pos..pos + 8].copy_from_slice(&1e-308f64.to_le_bytes());
    let (lossy_ds, lossy_report) = read_table("nonfinite", &t, &x, None, None).unwrap().unwrap();
    assert_eq!(lossy_ds.features.len(), 1);
    assert!(lossy_ds.features[0].geometry.is_none());
    assert_eq!(lossy_report.skipped, 1);
    assert!(
        lossy_report.messages.iter().any(|m| {
            m.loss == Some(crate::loss::LossCode::DroppedGeometry)
                && m.as_str() == "nonfinite: 1 feature had an unreadable or non-finite geometry and is kept without geometry"
        }),
        "{lossy_report:?}"
    );

    let (clean_t, clean_x) = table(1, &[F::Oid, F::Shape { z: false, wkt: "" }], &[vec![V::Blob(pt)]]);
    let (clean_ds, clean_report) = read_table("clean", &clean_t, &clean_x, None, None).unwrap().unwrap();
    assert_eq!(clean_ds.features.len(), 1);
    assert!(clean_ds.features[0].geometry.is_some());
    assert_eq!(clean_report.skipped, 0);
    assert!(!clean_report.messages.iter().any(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)), "{clean_report:?}");
}

#[test]
fn two_tables_that_lose_as_much_each_say_it() {
    // A point whose coordinates overflow at a scale of 1e-308: kept without geometry, in each of
    // two tables. Each says it by its own name; notes the tables share are said once.
    let mut pt = varuint(1);
    pt.extend(varuint(1000));
    pt.extend(varuint(2));
    let lossy = || {
        let (mut t, x) = table(1, &[F::Oid, F::Shape { z: false, wkt: "" }], &[vec![V::Blob(pt.clone())]]);
        let pos = t.windows(8).position(|w| w == 1000.0f64.to_le_bytes()).unwrap();
        t[pos..pos + 8].copy_from_slice(&1e-308f64.to_le_bytes());
        (t, x)
    };
    let layers = read_files(&geodatabase(vec![("First", lossy()), ("Second", lossy())])).unwrap();
    for (table, (_, report)) in ["First", "Second"].iter().zip(&layers) {
        let said = format!("{table}: 1 feature had an unreadable or non-finite geometry and is kept without geometry");
        assert!(report.messages.iter().any(|m| m.as_str() == said), "{:?}", report.messages);
    }
    // Clean points: neither says it.
    let clean = || table(1, &[F::Oid, F::Shape { z: false, wkt: "" }], &[vec![V::Blob(pt.clone())]]);
    let layers = read_files(&geodatabase(vec![("First", clean()), ("Second", clean())])).unwrap();
    assert!(layers.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("unreadable"))), "{layers:?}");
}

#[test]
fn multipatch_inner_rings_respect_ring_budget() {
    let ring = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]];
    let parts = vec![ring; 6];
    // 1 outer ring (kind 2) followed by 5 inner rings (kind 3).
    let kinds = [2, 3, 3, 3, 3, 3];
    let (got, truncated) = faces_limited(&parts, &kinds, 3);
    assert!(truncated, "inner rings past the ring budget must set truncated");
    let total_rings: usize = got.iter().map(Vec::len).sum();
    assert_eq!(total_rings, 3);
}

/// A binary field and a geometry field after the first are left out of the layer, and said, once
/// for the table and by its name; a table without them says nothing (#2916).
#[test]
fn binary_and_extra_geometry_fields_are_said_and_left_out() {
    let square = || V::Blob(polygon(&square(0.0, 0.0, 10.0)));
    let shape = F::Shape { z: false, wkt: LONLAT };
    let said = |fields: &[F], row: Vec<V>, name: &'static str| {
        let files = geodatabase(vec![(name, table(4, fields, &[row]))]);
        let layers = read_files(&files).unwrap();
        let (ds, report) = layers.into_iter().next().unwrap();
        let names: Vec<String> = ds.fields.iter().map(|f| f.name.clone()).collect();
        assert!(matches!(&ds.features[0].geometry, Some(Geometry::Polygon(_))), "{:?}", ds.features[0].geometry);
        assert_eq!(report.skipped, 0, "{report:?}");
        assert!(report.messages.iter().all(|n| n.loss == Some(crate::loss::LossCode::DroppedColumn)));
        (names, report.messages.texts().map(str::to_string).collect::<Vec<_>>())
    };
    // One binary field: the values after it keep their place.
    let (names, messages) =
        said(&[F::Oid, shape, F::Blob("scan"), F::Text("name")], vec![square(), V::Blob(vec![1, 2, 3]), V::Text(Some("a"))], "photos");
    assert_eq!(names, ["OBJECTID", "name"]);
    assert_eq!(messages, ["photos: 1 column of a type RustGIS has no field for was left out: scan (binary)"]);
    // A binary field and a second geometry field, each named with its kind.
    let (names, messages) = said(
        &[F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name"), F::Blob("scan"), F::Shape2("Shape_2")],
        vec![square(), V::Text(Some("a")), V::Blob(vec![9]), square()],
        "photos",
    );
    assert_eq!(names, ["OBJECTID", "name"]);
    assert_eq!(messages, ["photos: 2 columns of types RustGIS has no field for were left out: scan (binary), Shape_2 (geometry)"]);
    // Thirteen are counted and the first twelve named.
    let blobs: Vec<&'static str> = ["b01", "b02", "b03", "b04", "b05", "b06", "b07", "b08", "b09", "b10", "b11", "b12", "b13"].into();
    let mut fields = vec![F::Oid, F::Shape { z: false, wkt: LONLAT }];
    fields.extend(blobs.iter().map(|n| F::Blob(n)));
    let mut row = vec![square()];
    row.extend(blobs.iter().map(|_| V::Blob(Vec::new())));
    let (_, messages) = said(&fields, row, "many");
    let named: Vec<String> = blobs.iter().take(12).map(|n| format!("{n} (binary)")).collect();
    assert_eq!(messages, [format!("many: 13 columns of types RustGIS has no field for were left out: {} and 1 more", named.join(", "))]);
    // Nothing left out: nothing said.
    let (names, messages) =
        said(&[F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name")], vec![square(), V::Text(Some("a"))], "clean");
    assert_eq!(names, ["OBJECTID", "name"]);
    assert!(messages.is_empty(), "{messages:?}");
    // Two tables with the same field each say it: the table's name tells them apart.
    let one = |name| (name, table(4, &[F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Blob("scan")], &[vec![square(), V::Blob(vec![1])]]));
    let layers = read_files(&geodatabase(vec![one("north"), one("south")])).unwrap();
    let all: Vec<String> = layers.iter().flat_map(|(_, r)| r.messages.texts().map(str::to_string)).collect();
    assert_eq!(
        all,
        [
            "north: 1 column of a type RustGIS has no field for was left out: scan (binary)",
            "south: 1 column of a type RustGIS has no field for was left out: scan (binary)"
        ]
    );
}

/// A feature class's area and length fields, which the geodatabase keeps for each shape as stored
/// (#4170), are left out with one coded notice per layer: the ones its `GDB_Items` definition
/// names, else a 64-bit Double `Shape_Area` or `Shape_Length` on a polygon or line class with no
/// feature class definition. A point class's, and a field of that name a definition doesn't name, are kept.
#[test]
fn shape_area_and_length_are_left_out_and_said() {
    let shape = || F::Shape { z: false, wkt: LONLAT };
    let defined = |area: &str, length: &str| {
        format!("<DEFeatureClassInfo><AreaFieldName>{area}</AreaFieldName><LengthFieldName>{length}</LengthFieldName></DEFeatureClassInfo>")
    };
    // Lakes' definition names neither field: a polygon class written without them.
    // Its root is written as GDAL writes it.
    let lakes = r#"<typens:DEFeatureClassInfo xsi:type="typens:DEFeatureClassInfo"><ShapeType>esriGeometryPolygon</ShapeType></typens:DEFeatureClassInfo>"#.to_string();
    // A domain of Zones' or Roads' name isn't their definition: it neither hides Zones' fields
    // nor stands for Roads' missing definition.
    let domain = |name: &str| format!("<GPCodedValueDomain2><DomainName>{name}</DomainName></GPCodedValueDomain2>");
    let items: Vec<Vec<V>> = [
        ("zones", domain("zones")),
        // One whose text names a feature class definition is still a domain: only the root counts.
        ("Roads", domain("Roads").replace("</DomainName>", "</DomainName><Description>not a DEFeatureClassInfo</Description>")),
        ("Zones", defined("Shape_Area", "Shape_Length")),
        ("Parcels", defined("Area_Geo", "")),
        ("Lakes", lakes),
    ]
    .into_iter()
    .map(|(name, definition)| vec![V::Text(Some(name)), V::Text(Some(definition.leak()))])
    .collect();
    let mut line = polygon(&[(0.0, 0.0), (1.0, 1.0)]);
    line[0] = 3;
    let files = geodatabase(vec![
        ("GDB_Items", table(0, &[F::Oid, F::Text("Name"), F::Text("Definition")], &items)),
        (
            "Zones",
            table(
                4,
                &[F::Oid, shape(), F::Text("name"), F::Double("Shape_Area"), F::Double("Shape_Length")],
                &[vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Text(Some("west")), V::Double(Some(4.0e6)), V::Double(Some(8000.0))]],
            ),
        ),
        (
            "Parcels",
            table(
                4,
                &[F::Oid, shape(), F::Double("Shape_Area"), F::Double("Area_Geo")],
                &[vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Double(Some(12.5)), V::Double(Some(4.0e6))]],
            ),
        ),
        (
            "Lakes",
            table(4, &[F::Oid, shape(), F::Double("Shape_Area")], &[vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Double(Some(7.0))]]),
        ),
        (
            "Wells",
            table(
                1,
                &[F::Oid, shape(), F::Double("Shape_Area"), F::Double("Shape_Length")],
                &[vec![V::Text(None), V::Double(Some(1.0)), V::Double(Some(2.0))]],
            ),
        ),
        (
            "Roads",
            table(
                3,
                &[F::Oid, shape(), F::Single("Shape_Area"), F::Double("Shape_Length")],
                &[vec![V::Blob(line), V::Single(Some(3.5)), V::Double(Some(1.4))]],
            ),
        ),
    ]);
    let layers = read_files(&files).unwrap();
    let layer = |name: &str| layers.iter().find(|(ds, _)| ds.name == name).unwrap_or_else(|| panic!("no {name}"));
    let fields = |name: &str| layer(name).0.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    let said = |name: &str| {
        let notes: Vec<_> = layer(name).1.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedShapeMeasure)).collect();
        assert!(notes.len() <= 1, "{name}: {notes:?}");
        notes.first().map(|n| n.text.clone())
    };
    assert_eq!(fields("Zones"), ["OBJECTID", "name"]);
    assert_eq!(layer("Zones").0.features.iter().next().unwrap().attrs, [Value::Int(1), Value::Text("west".into())]);
    let zones = said("Zones").expect("Zones: the fields left out are said");
    assert!(zones.starts_with("Zones: Shape_Area and Shape_Length were left out"), "{zones}");
    assert!(zones.contains("describe the source geometry") && zones.contains("Calculate Geometry"), "{zones}");
    // Its definition names another area field: a field the user named `Shape_Area` is theirs.
    assert_eq!(fields("Parcels"), ["OBJECTID", "Shape_Area"]);
    assert_eq!(layer("Parcels").0.features.iter().next().unwrap().attrs, [Value::Int(1), Value::Float(12.5)]);
    assert!(said("Parcels").is_some_and(|n| n.starts_with("Parcels: Area_Geo was left out: it describes")), "{:?}", said("Parcels"));
    // A definition that names neither field answers too: the default names are only for a class
    // with no definition, so the user's `Shape_Area` is kept.
    assert_eq!(fields("Lakes"), ["OBJECTID", "Shape_Area"]);
    assert_eq!(said("Lakes"), None);
    // A point class has no area or length to keep in step.
    assert_eq!(fields("Wells"), ["OBJECTID", "Shape_Area", "Shape_Length"]);
    assert_eq!(said("Wells"), None);
    // Without a definition, only a 64-bit Double of the default names is taken for one: a 32-bit
    // `Shape_Area` is the user's, and a domain of Roads' name isn't its definition.
    assert_eq!(fields("Roads"), ["OBJECTID", "Shape_Area"]);
    assert_eq!(layer("Roads").0.features.iter().next().unwrap().attrs, [Value::Int(1), Value::Float(3.5)]);
    assert!(said("Roads").is_some_and(|n| n.starts_with("Roads: Shape_Length was left out")), "{:?}", said("Roads"));
}

/// A definition is a feature class's by its root element's name, past a prolog and comments, and
/// whatever its prefix; a mention of the name below another root doesn't count.
#[test]
fn a_definition_is_known_by_its_root_element() {
    for (def, root) in [
        ("<DEFeatureClassInfo><A/></DEFeatureClassInfo>", "DEFeatureClassInfo"),
        ("<?xml version=\"1.0\"?>\n<!-- c --><typens:DEFeatureClassInfo xmlns:typens=\"x\">", "DEFeatureClassInfo"),
        ("<GPCodedValueDomain2><Description>DEFeatureClassInfo</Description></GPCodedValueDomain2>", "GPCodedValueDomain2"),
        ("<DEFeatureClassInfo/>", "DEFeatureClassInfo"),
        ("", ""),
        ("<?xml", ""),
        ("text", ""),
    ] {
        assert_eq!(super::root_name(def), root, "{def}");
    }
}

/// A File Geodatabase raster dataset (`X` with `fras_ras_X`/`fras_bnd_X`/`fras_blk_X`) is
/// reported in `Read::rasters`, not `unread`, and its four `fras_*` storage tables are left out
/// of both `layers` and `read` (#4251). A user table starting with `fras_` with no matching
/// dataset stays a table, and a standalone table with a raster field stays in `unread`.
#[test]
fn raster_dataset_hides_fras_tables_and_reports_rasters() {
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let write_gdb = |dir: &std::path::Path, files: &[(String, Vec<u8>)]| {
        std::fs::create_dir_all(dir).unwrap();
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
    };
    let root = Dir(std::env::temp_dir().join(format!("rustgis-filegdb-raster-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&root.0);
    let raster_tbl = || table(0, &[F::Oid, F::Raster("RASTER")], &[]);
    let blob_tbl = |col: &'static str| table(0, &[F::Oid, F::Blob(col)], &[vec![V::Blob(vec![1, 2, 3])]]);
    let int_tbl = || table(0, &[F::Oid, F::Int("band_id")], &[vec![V::Int(Some(1))]]);

    // 1. Raster-only geodatabase (`int8` + its four `fras_*` storage tables).
    let raster_only = root.0.join("int8.gdb");
    let files = geodatabase(vec![
        ("int8", raster_tbl()),
        ("fras_ras_int8", blob_tbl("storage_def")),
        ("fras_aux_int8", blob_tbl("object")),
        ("fras_blk_int8", blob_tbl("block_data")),
        ("fras_bnd_int8", int_tbl()),
    ]);
    write_gdb(&raster_only, &files);
    assert_eq!(names(&raster_only), ["int8"]);
    let r = read_dir(&raster_only, None).unwrap();
    assert!(r.layers.is_empty(), "{:?}", r.layers);
    assert!(r.unread.is_empty(), "{:?}", r.unread);
    assert_eq!(r.rasters, ["int8"]);
    // Asking by raster name or any of its `fras_*` companions does not fail with "no such layer".
    for picked in ["int8", "INT8", "fras_ras_int8", "FRAS_BLK_INT8", "fras_aux_int8", "fras_bnd_int8"] {
        let r = read_dir(&raster_only, Some(picked)).unwrap();
        assert!(r.layers.is_empty() && r.unread.is_empty(), "{picked}: {r:?}");
        assert_eq!(r.rasters, ["int8"], "{picked}");
    }
    assert!(matches!(read_dir(&raster_only, Some("missing")), Err(DataError::Format(m)) if m.contains("no layer 'missing'")));

    // 2. Mixed geodatabase: feature class, two rasters (mixed-case companions and `fras_bnd_` only),
    //    ordinary `fras_*` user tables with no matching dataset, and a standalone raster-field table.
    let mixed = root.0.join("mixed.gdb");
    let files = geodatabase(vec![
        (
            "Roads",
            table(
                4,
                &[F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name")],
                &[vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Text(Some("Main"))]],
            ),
        ),
        ("int8", raster_tbl()),
        ("FRAS_RAS_INT8", blob_tbl("storage_def")),
        ("Fras_Aux_int8", blob_tbl("object")),
        ("fras_blk_Int8", blob_tbl("block_data")),
        ("fras_bnd_int8", int_tbl()),
        ("dem", raster_tbl()),
        ("fras_bnd_dem", int_tbl()),
        ("fras_notes", table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("keep"))]])),
        ("fras_ras_orphan", table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("keep"))]])),
        ("solo_raster_field", raster_tbl()),
    ]);
    write_gdb(&mixed, &files);
    assert_eq!(names(&mixed), ["Roads", "int8", "dem", "fras_notes", "fras_ras_orphan", "solo_raster_field"]);
    let r = read_dir(&mixed, None).unwrap();
    let names: Vec<&str> = r.layers.iter().map(|(ds, _)| ds.name.as_str()).collect();
    assert_eq!(names, ["Roads", "fras_notes", "fras_ras_orphan"]);
    assert_eq!(r.rasters, ["int8", "dem"]);
    assert_eq!(r.unread.len(), 1, "{:?}", r.unread);
    assert_eq!(r.unread[0].0, "solo_raster_field");
    assert!(r.unread[0].1.contains("raster field") && r.unread[0].1.contains("'RASTER'"), "{:?}", r.unread);
    // Picking the feature class skips the rasters cleanly.
    let picked = read_dir(&mixed, Some("Roads")).unwrap();
    assert_eq!(picked.layers.len(), 1);
    assert!(picked.rasters.is_empty() && picked.unread.is_empty());

    // `list` marks raster datasets explicitly while keeping `fras_*` storage tables hidden.
    assert_eq!(
        list(&mixed).unwrap().entries,
        vec![
            LayerEntry { name: "Roads".into(), raster: false },
            LayerEntry { name: "int8".into(), raster: true },
            LayerEntry { name: "dem".into(), raster: true },
            LayerEntry { name: "fras_notes".into(), raster: false },
            LayerEntry { name: "fras_ras_orphan".into(), raster: false },
            LayerEntry { name: "solo_raster_field".into(), raster: false },
        ]
    );
    // `raster_files` resolves canonical names (case-insensitively and via `fras_*` companions),
    // returns only the raster's own table and its `fras_*` storage files (never unrelated tables),
    // and lists the other raster datasets in catalog order.
    assert!(raster_files(&raster_only, None).unwrap().others.is_empty());
    let int8_files = raster_files(&mixed, Some("INT8")).unwrap();
    assert_eq!(int8_files.name, "int8");
    assert_eq!(int8_files.others, vec!["dem"]);
    // Catalog rows: 2=Roads, 3=int8, 4=FRAS_RAS_INT8, 5=Fras_Aux_int8, 6=fras_blk_Int8, 7=fras_bnd_int8.
    assert_eq!(
        int8_files.files,
        vec![
            "a00000003.gdbtable",
            "a00000003.gdbtablx",
            "a00000004.gdbtable",
            "a00000004.gdbtablx",
            "a00000005.gdbtable",
            "a00000005.gdbtablx",
            "a00000006.gdbtable",
            "a00000006.gdbtablx",
            "a00000007.gdbtable",
            "a00000007.gdbtablx",
        ]
    );
    assert_eq!(raster_files(&mixed, Some("fras_blk_int8")).unwrap(), int8_files);
    assert_eq!(raster_files(&mixed, None).unwrap(), int8_files);
    let dem_files = raster_files(&mixed, Some("dem")).unwrap();
    assert_eq!(dem_files.name, "dem");
    assert_eq!(dem_files.others, vec!["int8"]);
    assert_eq!(dem_files.files, vec!["a00000008.gdbtable", "a00000008.gdbtablx", "a00000009.gdbtable", "a00000009.gdbtablx"]);
    assert!(raster_files(&mixed, Some("Roads")).is_err());
}

/// A field with a default value always carries its default bytes in the header, even when the
/// editable flag (0x04) is unset — as ArcGIS Pro writes `VALIDATIONSTATUS` (Int16, flags 0x03,
/// 2-byte default) for attribute rules (#4502).
#[test]
fn non_editable_fields_with_default_values_keep_following_fields_intact() {
    const DEFAULT_STATUS: [u8; 2] = 6i16.to_le_bytes();
    // Both `AFTER` (length 5: previously corrupted to `\u{0500}AFTER`) and `REMARKS` (length 7:
    // previously refused as an unknown field), for non-editable flags (0x03, 0x02) and editable
    // flags (0x05, 0x07).
    for (flag, status_val) in [(0x03, Some(6)), (0x02, Some(6)), (0x05, Some(6)), (0x07, Some(6)), (0x03, None)] {
        for (last, last_val) in [("AFTER", "keep-after"), ("REMARKS", "keep-remarks")] {
            let fields = [F::Text("NAME"), F::Short("STATUS", flag, &DEFAULT_STATUS), F::Text(last)];
            let rows = vec![vec![V::Text(Some("alpha")), V::Short(status_val), V::Text(Some(last_val))]];
            let (t, x) = table(0, &fields, &rows);
            let (ds, report) = read_table("rules", &t, &x, None, None).unwrap().unwrap();
            assert_eq!(report.skipped, 0, "flag={flag:#x} last={last}: {report:?}");
            let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["NAME", "STATUS", last], "flag={flag:#x}");
            let expected_status = status_val.map_or(Value::Null, |v| Value::Int(i64::from(v)));
            assert_eq!(
                ds.features[0].attrs,
                vec![Value::Text("alpha".into()), expected_status, Value::Text(last_val.into())],
                "flag={flag:#x} last={last}"
            );
        }
    }

    // Same for a Text field with a default value, with and without the editable flag (0x04).
    for flag in [0x03, 0x02, 0x05, 0x07] {
        for (last, last_val) in [("AFTER", "after-text"), ("REMARKS", "remarks-text")] {
            let fields = [F::TextDefault("NAME", flag, b"default-name"), F::Text(last)];
            let rows = vec![vec![V::Text(Some("beta")), V::Text(Some(last_val))]];
            let (t, x) = table(0, &fields, &rows);
            let (ds, report) = read_table("text_defaults", &t, &x, None, None).unwrap().unwrap();
            assert_eq!(report.skipped, 0, "flag={flag:#x} last={last}: {report:?}");
            let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["NAME", last], "flag={flag:#x}");
            assert_eq!(ds.features[0].attrs, vec![Value::Text("beta".into()), Value::Text(last_val.into())], "flag={flag:#x} last={last}");
        }
    }
}

/// Writes a mixed File Geodatabase fixture at `dir` with `Roads` (row 2), `int8` (row 3) +
/// its four `fras_*_int8` storage tables (rows 4–7), `dem` (row 8) + `fras_bnd_dem` (row 9),
/// and an unrelated `fras_notes` table (row 10).
pub(crate) fn write_mixed_raster_fixture(dir: &std::path::Path) {
    let raster_tbl = || table(0, &[F::Oid, F::Raster("RASTER")], &[]);
    let blob_tbl = |col: &'static str| table(0, &[F::Oid, F::Blob(col)], &[vec![V::Blob(vec![1, 2, 3])]]);
    let int_tbl = || table(0, &[F::Oid, F::Int("band_id")], &[vec![V::Int(Some(1))]]);
    let files = geodatabase(vec![
        (
            "Roads",
            table(
                4,
                &[F::Oid, F::Shape { z: false, wkt: LONLAT }, F::Text("name")],
                &[vec![V::Blob(polygon(&square(0.0, 0.0, 1.0))), V::Text(Some("Main"))]],
            ),
        ),
        ("int8", raster_tbl()),
        ("fras_ras_int8", blob_tbl("storage_def")),
        ("fras_aux_int8", blob_tbl("object")),
        ("fras_blk_int8", blob_tbl("block_data")),
        ("fras_bnd_int8", int_tbl()),
        ("dem", raster_tbl()),
        ("fras_bnd_dem", int_tbl()),
        ("fras_notes", table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("keep"))]])),
    ]);
    std::fs::create_dir_all(dir).unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

/// A geodatabase of `n` one-row attribute tables, `t000`, `t001`, …, in catalog order, then the
/// tables of `after`.
fn many_tables_then(n: usize, after: Vec<(&'static str, (Vec<u8>, Vec<u8>))>) -> Vec<(String, Vec<u8>)> {
    static NAMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| (0..MAX_TABLES + 8).map(|i| format!("t{i:03}")).collect());
    assert!(n <= NAMES.len());
    let tables = NAMES
        .iter()
        .take(n)
        .map(|name| (name.as_str(), table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("row"))]])))
        .chain(after)
        .collect();
    geodatabase(tables)
}

fn many_tables(n: usize) -> Vec<(String, Vec<u8>)> {
    many_tables_then(n, Vec::new())
}

fn read_many(files: &[(String, Vec<u8>)], layer: Option<&str>) -> Read {
    read("many", &|name: &str| Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())), layer).unwrap()
}

fn own(names: &[&str]) -> Vec<OwnTable> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| OwnTable { row: i as u64 + 2, name: n.to_string(), compressed: false, raster: false, name_unreadable: 0 })
        .collect()
}

/// The tables past the limit are counted and named, the first five, as a loss; none at the limit.
/// Failed before the change: they were cut without a word (#4585).
#[test]
fn tables_past_the_limit_are_counted_and_named() {
    let names: Vec<String> = (0..MAX_TABLES + 8).map(|i| format!("t{i:03}")).collect();
    let with = |n: usize| own(&names.iter().take(n).map(String::as_str).collect::<Vec<_>>());
    let cut = |n: usize, done: &str| {
        let mut tables = with(n);
        let said = cut_to_limit("many", &mut tables, done).map(|(count, note)| (count, note.loss, note.text));
        assert_eq!(tables.len(), n.min(MAX_TABLES));
        assert_eq!(tables.last().map(|t| t.name.as_str()), names.get(n.min(MAX_TABLES) - 1).map(String::as_str));
        said
    };
    assert_eq!(cut(MAX_TABLES, "read"), None);
    let over = Some(crate::loss::LossCode::DroppedOverLimit);
    assert_eq!(cut(MAX_TABLES + 1, "read"), Some((1, over, "many: 1 dataset past the first 512 isn't read: t512".into())));
    assert_eq!(cut(MAX_TABLES + 2, "listed"), Some((2, over, "many: 2 datasets past the first 512 aren't listed: t512 and t513".into())));
    assert_eq!(
        cut(MAX_TABLES + 8, "read"),
        Some((8, over, "many: 8 datasets past the first 512 aren't read: t512, t513, t514, t515, t516 and 3 more".into()))
    );
    // A name's control characters are written as escapes, as in every notice.
    let mut tables = with(MAX_TABLES);
    tables.extend(own(&["roads\n\u{1b}[31mFAKE"]));
    let (_, note) = cut_to_limit("many", &mut tables, "read").unwrap();
    assert_eq!(note.text, "many: 1 dataset past the first 512 isn't read: roads\\u{a}\\u{1b}[31mFAKE");
}

/// A geodatabase of more tables than the limit reads the first 512 and says the rest; one named in
/// `layer` is read wherever it is in the catalog. Failed before the change: 512 read and nothing
/// said, and `"layer": "t515"` gave "no layer 't515'" (#4585).
#[test]
fn a_geodatabase_past_the_table_limit_says_the_rest_and_finds_one_by_name() {
    let files = many_tables(MAX_TABLES + 8);
    let all = read_many(&files, None);
    assert_eq!(all.layers.len(), MAX_TABLES);
    assert!(all.unread.is_empty(), "{:?}", all.unread);
    let notes: Vec<_> = all.notes.iter().map(|n| (n.loss, n.text.as_str())).collect();
    assert_eq!(
        notes,
        [(
            Some(crate::loss::LossCode::DroppedOverLimit),
            "many: 8 datasets past the first 512 aren't read: t512, t513, t514, t515, t516 and 3 more"
        )]
    );
    let picked = read_many(&files, Some("T515"));
    assert_eq!(picked.layers.iter().map(|(ds, _)| ds.name.as_str()).collect::<Vec<_>>(), ["t515"]);
    assert!(picked.notes.is_empty() && picked.unread.is_empty());
    // None of the first 512 readable (their files gone): the error says the rest weren't tried.
    let catalog_only: Vec<_> = many_tables(MAX_TABLES + 1).into_iter().filter(|(n, _)| n.starts_with("a00000001.")).collect();
    let err = read("many", &|name: &str| Ok(catalog_only.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())), None).unwrap_err();
    assert_eq!(
        err.to_string(),
        "unsupported file type: many: t000: its files a00000002.gdbtable and a00000002.gdbtablx are missing; many: 1 dataset past the first 512 isn't read: t512"
    );
    // At the limit, nothing is said.
    let at = read_many(&many_tables(MAX_TABLES), None);
    assert_eq!(at.layers.len(), MAX_TABLES);
    assert!(at.notes.is_empty(), "{:?}", at.notes);
}

/// Listing a geodatabase folder past the limit counts and says those left out, and a raster dataset
/// past it is still found by name. Failed before the change: 512 listed, nothing counted, and
/// "no raster dataset 'dem'" (#4585).
#[test]
fn listing_a_geodatabase_past_the_table_limit_counts_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let gdb = dir.path().join("many.gdb");
    std::fs::create_dir(&gdb).unwrap();
    // 514 tables, then a raster dataset, `dem`, the 515th (its storage table isn't listed).
    let raster =
        vec![("dem", table(0, &[F::Oid, F::Raster("RASTER")], &[])), ("fras_bnd_dem", table(0, &[F::Oid, F::Int("band_id")], &[]))];
    for (name, bytes) in many_tables_then(MAX_TABLES + 2, raster) {
        std::fs::write(gdb.join(name), bytes).unwrap();
    }
    let listing = list(&gdb).unwrap();
    assert_eq!(listing.entries.len(), MAX_TABLES);
    assert_eq!(
        listing.past_limit.map(|(count, n)| (count, n.loss, n.text)),
        Some((
            3,
            Some(crate::loss::LossCode::DroppedOverLimit),
            "many: 3 datasets past the first 512 aren't listed: t512, t513 and dem".into()
        ))
    );
    assert_eq!(names(&gdb).len(), MAX_TABLES);
    // A raster dataset past the limit is still found by name, by itself or by its storage table.
    for named in ["dem", "fras_bnd_DEM"] {
        let files = raster_files(&gdb, Some(named)).unwrap();
        assert_eq!((files.name.as_str(), files.files.len()), ("dem", 4), "{named}");
    }
    assert_eq!(read_dir(&gdb, Some("dem")).unwrap().rasters, ["dem"]);
}

/// A table whose file isn't a regular file (a folder here; a named pipe on Unix below) is refused
/// before it is opened, by name, apart from the tables GDAL may read. Failed before the change: a
/// folder gave the system's read error, and a named pipe waited for a writer (#4585).
#[test]
fn a_table_file_that_isnt_a_regular_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let gdb = dir.path().join("odd.gdb");
    std::fs::create_dir(&gdb).unwrap();
    for (name, bytes) in many_tables(2) {
        if name != "a00000002.gdbtable" {
            std::fs::write(gdb.join(name), bytes).unwrap();
        }
    }
    std::fs::create_dir(gdb.join("a00000002.gdbtable")).unwrap();
    let read = read_dir(&gdb, None).unwrap();
    assert_eq!(read.layers.iter().map(|(ds, _)| ds.name.as_str()).collect::<Vec<_>>(), ["t001"]);
    assert!(read.unread.is_empty(), "{:?}", read.unread);
    assert_eq!(read.refused, [("t000".to_string(), "its file a00000002.gdbtable isn't a regular file".to_string())]);
    // Asked for alone, it is refused the same, not turned into an error its caller would hand
    // to GDAL.
    let alone = read_dir(&gdb, Some("t000")).unwrap();
    assert!(alone.layers.is_empty() && alone.unread.is_empty());
    assert_eq!(alone.refused, read.refused);
    // GDAL isn't given that folder either, nor one whose catalog is such a file (which isn't a
    // geodatabase to the native reader); another folder inside it is no table file.
    assert_eq!(special_file(&gdb).as_deref(), Some("its file a00000002.gdbtable isn't a regular file"));
    std::fs::remove_dir(gdb.join("a00000002.gdbtable")).unwrap();
    std::fs::create_dir(gdb.join("notes")).unwrap();
    assert_eq!(special_file(&gdb), None);
    std::fs::remove_file(gdb.join("a00000001.gdbtable")).unwrap();
    std::fs::create_dir(gdb.join("a00000001.gdbtable")).unwrap();
    assert!(!is_geodatabase(&gdb));
    assert_eq!(special_file(&gdb).as_deref(), Some("its file a00000001.gdbtable isn't a regular file"));
}

/// A named pipe in place of a table's file is refused without waiting for a writer (#4585).
#[cfg(unix)]
#[test]
fn a_table_file_that_is_a_named_pipe_is_refused_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let gdb = dir.path().join("pipe.gdb");
    std::fs::create_dir(&gdb).unwrap();
    for (name, bytes) in many_tables(2) {
        if name != "a00000002.gdbtable" {
            std::fs::write(gdb.join(name), bytes).unwrap();
        }
    }
    assert!(std::process::Command::new("mkfifo").arg(gdb.join("a00000002.gdbtable")).status().unwrap().success());
    // GDAL isn't given the folder either (its open would wait on the pipe), nor a `.gdb` path
    // that is itself a pipe.
    assert_eq!(special_file(&gdb).as_deref(), Some("its file a00000002.gdbtable isn't a regular file"));
    let piped = dir.path().join("piped.gdb");
    assert!(std::process::Command::new("mkfifo").arg(&piped).status().unwrap().success());
    assert_eq!(special_file(&piped).as_deref(), Some("its file piped.gdb isn't a regular file"));
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = done.send(read_dir(&gdb, None).map(|r| r.refused).map_err(|e| e.to_string()));
        })
        .unwrap();
    // test-wait: a read that opened the pipe would never finish; the deadline makes that a failure, not a hang.
    let refused = finished.recv_timeout(std::time::Duration::from_secs(60)).expect("reading a named pipe must not wait on it");
    assert_eq!(refused.unwrap(), [("t000".to_string(), "its file a00000002.gdbtable isn't a regular file".to_string())]);
}

/// Item definitions the catalog lists but that can't be read are said, with what follows from it;
/// the tables are still read. Definitions refused as not a regular file keep the unread tables from
/// GDAL too, and a refused catalog index is an error [`refuses`] knows. Failed before the change:
/// they were dropped without a word, or the refusal was the system's read error (#4585).
#[test]
fn item_definitions_that_cant_be_read_are_said() {
    // t000 (row 2) readable, t001 (row 3) without its files, GDB_Items (row 4) refused.
    let files: Vec<_> = many_tables_then(2, vec![("GDB_Items", table(0, &[F::Oid, F::Text("Name"), F::Text("Definition")], &[]))])
        .into_iter()
        .filter(|(n, _)| !n.starts_with("a00000003."))
        .collect();
    let refusing = |refused: &'static str| {
        let files = files.clone();
        move |name: &str| {
            if name.starts_with(refused) {
                return Err(DataError::Format(not_regular(name)));
            }
            Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone()))
        }
    };
    let without = read("many", &refusing("a00000004."), None).unwrap();
    assert_eq!(without.layers.len(), 1);
    let notes: Vec<_> = without.notes.iter().map(|n| (n.loss, n.text.as_str())).collect();
    assert_eq!(
        notes,
        [(
            None,
            "many: its item definitions (GDB_Items) couldn't be read: its file a00000004.gdbtable isn't a regular file; each table's coordinate system is read from its own WKT, and its area and length fields are found by their names"
        )]
    );
    assert!(without.unread.is_empty(), "{:?}", without.unread);
    assert_eq!(
        without.refused,
        [(
            "t001".to_string(),
            "its files a00000003.gdbtable and a00000003.gdbtablx are missing; GDAL isn't tried: its file a00000004.gdbtable isn't a regular file".to_string()
        )]
    );
    // Readable definitions say nothing, and the table without its files is left for GDAL.
    let plain = read_many(&files, None);
    assert!(plain.notes.is_empty() && plain.refused.is_empty());
    assert_eq!(plain.unread.len(), 1);
    // Definitions that don't parse, or lack the fields that hold them, are said the same.
    let with_items = |(t, x): (Vec<u8>, Vec<u8>)| -> Vec<String> {
        let swapped: Vec<_> = files
            .iter()
            .map(|(n, b)| match n.as_str() {
                "a00000004.gdbtable" => (n.clone(), t.clone()),
                "a00000004.gdbtablx" => (n.clone(), x.clone()),
                _ => (n.clone(), b.clone()),
            })
            .collect();
        read_many(&swapped, None).notes.into_iter().map(|n| n.text).collect()
    };
    let (_, index) = table(0, &[F::Oid], &[]);
    let junk = with_items((b"junk".to_vec(), index));
    assert!(
        junk.len() == 1 && junk[0].starts_with("many: its item definitions (GDB_Items) couldn't be read: its table doesn't parse: "),
        "{junk:?}"
    );
    assert_eq!(
        with_items(table(0, &[F::Oid, F::Text("Name")], &[])),
        [
            "many: its item definitions (GDB_Items) couldn't be read: it lacks its Name or Definition field; each table's coordinate system is read from its own WKT, and its area and length fields are found by their names"
        ]
    );
    // A refused catalog index is an error its callers keep from GDAL; another error isn't one.
    let err = read("many", &refusing("a00000001.gdbtablx"), None).unwrap_err();
    assert_eq!(err.to_string(), "its file a00000001.gdbtablx isn't a regular file");
    assert!(refuses(&err));
    assert!(!refuses(&DataError::Format("its file a00000002.gdbtable is missing".into())));
}

/// When no table can be read, the error shows the first one's name as notices do, its control
/// characters escaped. Failed before the change: a line break and an ESC reached the error (#4585).
#[test]
fn the_error_of_an_unreadable_geodatabase_escapes_the_table_name() {
    let mut files = geodatabase(vec![("roads\n\u{1b}[31mFAKE", table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("row"))]]))]);
    files.retain(|(n, _)| n != "a00000002.gdbtable");
    let err = read("ctrl", &|name: &str| Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())), None).unwrap_err();
    assert_eq!(err.to_string(), "unsupported file type: ctrl: roads\\u{a}\\u{1b}[31mFAKE: its file a00000002.gdbtable is missing");
}

/// A network dataset's internal tables are left out only beside a network dataset, by their own
/// names: a table `GDB_Items` defines, or one in another feature dataset, is kept (#4514).
#[test]
fn network_internal_tables_are_hidden_only_beside_a_network() {
    const NETWORK: &str = "{7771fc7d-a38b-4fd3-8225-639d17e9a131}";
    let row = |name: &'static str, path: &'static str, kind: &'static str, definition: &'static str| {
        vec![V::Text(Some(name)), V::Text(Some(path)), V::Text(Some(kind)), V::Text(Some(definition))]
    };
    let text = |name| (name, table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("row"))]]));
    let names = ["Kept", "n_1_props", "N_2_Props", "N_x_Props", "N_1_Other", "ND_1_DirtyAreas", "nd_2_dirtyobjects"];
    let gdb = |network: bool| {
        let mut items = vec![
            // Registered, so the user's own.
            row("N_2_Props", "\\N_2_Props", "", "<DETableInfo/>"),
            row("ND_1_DirtyAreas", "\\Other\\ND_1_DirtyAreas", "", "<DEFeatureClassInfo/>"),
            row("nd_2_dirtyobjects", "\\Roads\\nd_2_dirtyobjects", "", "<DETableInfo/>"),
        ];
        if network {
            items.push(row("Roads_ND", "\\ROADS\\Roads_ND", NETWORK, "<DENetworkDataset/>"));
        }
        let fields = [F::Oid, F::Text("Name"), F::Text("Path"), F::Text("Type"), F::Text("Definition")];
        let mut tables = vec![("GDB_Items", table(0, &fields, &items))];
        tables.extend(names.into_iter().map(text));
        let files = geodatabase(tables);
        read("test", &|name: &str| Ok(files.iter().find(|(n, _)| n == name).map(|(_, b)| b.clone())), None).unwrap()
    };
    let read_names = |r: &Read| r.layers.iter().map(|(ds, _)| ds.name.clone()).collect::<Vec<_>>();

    let without = gdb(false);
    assert_eq!(read_names(&without), names);
    assert!(without.notes.is_empty(), "{:?}", without.notes);

    let with = gdb(true);
    assert_eq!(read_names(&with), ["Kept", "N_2_Props", "N_x_Props", "N_1_Other", "ND_1_DirtyAreas"]);
    assert_eq!(with.feature_datasets, [("ND_1_DirtyAreas".to_string(), "Other".to_string())]);
    let notes: Vec<_> = with.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(notes, ["test: 2 internal tables of its network datasets aren't added; open one by its name with \"layer\""]);

    for (path, dataset) in [("", None), ("\\", None), ("\\a", None), ("\\a\\b", Some("a")), ("\\a\\b\\c", None)] {
        assert_eq!(feature_dataset(path).as_deref(), dataset, "{path:?}");
    }
}

/// A feature dataset `GDB_Items` defines is an item even with nothing listed in it, and one that
/// has something is listed once (#4514).
#[test]
fn a_feature_dataset_with_nothing_listed_is_still_an_item() {
    let row = |name: &'static str, path: &'static str, definition: &'static str| {
        vec![V::Text(Some(name)), V::Text(Some(path)), V::Text(Some("")), V::Text(Some(definition))]
    };
    let items = [
        row("Empty", "\\Empty", "<DEFeatureDataset/>"),
        row("Transport", "\\Transport", "<typens:DEFeatureDataset/>"),
        row("roads", "\\Transport\\roads", "<DETableInfo/>"),
    ];
    let fields = [F::Oid, F::Text("Name"), F::Text("Path"), F::Text("Type"), F::Text("Definition")];
    let roads = table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("row"))]]);
    let dir = tempfile::tempdir().unwrap();
    for (file, bytes) in geodatabase(vec![("GDB_Items", table(0, &fields, &items)), ("roads", roads)]) {
        std::fs::write(dir.path().join(file), bytes).unwrap();
    }
    let listed = list(dir.path()).unwrap();
    let items: Vec<_> = listed.items.iter().map(|i| (i.name.as_str(), i.kind, i.dataset.as_deref())).collect();
    assert_eq!(items, [("Transport", "featureDataset", None), ("Empty", "featureDataset", None), ("roads", "table", Some("Transport"))]);
}

/// A network's internal table read another way than [`read`] (through GDAL) is said as one (#4514).
#[test]
fn a_network_table_read_another_way_is_still_said() {
    let text = || table(0, &[F::Oid, F::Text("note")], &[vec![V::Text(Some("row"))]]);
    let network =
        vec![V::Text(Some("Net")), V::Text(Some("\\Roads\\Net")), V::Text(Some(NETWORK_DATASET)), V::Text(Some("<DENetworkDataset/>"))];
    let fields = [F::Oid, F::Text("Name"), F::Text("Path"), F::Text("Type"), F::Text("Definition")];
    let dir = tempfile::tempdir().unwrap();
    let gdb = dir.path().join("net.gdb");
    std::fs::create_dir(&gdb).unwrap();
    for (file, bytes) in geodatabase(vec![("GDB_Items", table(0, &fields, &[network])), ("N_1_Desc", text()), ("roads", text())]) {
        std::fs::write(gdb.join(file), bytes).unwrap();
    }
    let note = internal_table_note(&gdb, "n_1_desc").map(|n| n.text);
    assert_eq!(note.as_deref(), Some("net: N_1_Desc is an internal table of a network dataset"));
    assert!(internal_table_note(&gdb, "roads").is_none());
}

/// The feature dataset of a class in a geodatabase GDAL writes (3.6 or later) is read from its
/// item definitions.
#[test]
fn gdal_feature_dataset_is_read() {
    if !crate::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let gdb = dir.path().join("fd.gdb");
    let gdb_s = gdb.display().to_string();
    let csv = |name: &str, wkt: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, format!("id,WKT\n1,\"{wkt}\"\n")).unwrap();
        path.display().to_string()
    };
    let (a, b) = (csv("a.csv", "POINT (0 0)"), csv("b.csv", "LINESTRING (0 0,1 1)"));
    let run = |args: &[&str]| {
        let ok = std::process::Command::new("ogr2ogr").args(args).status().is_ok_and(|s| s.success());
        assert!(ok, "ogr2ogr {args:?}");
    };
    let common = ["-a_srs", "EPSG:4326", "-oo", "GEOM_POSSIBLE_NAMES=WKT"];
    let mut first = vec!["-f", "OpenFileGDB", &gdb_s, &a, "-nln", "root_points", "-nlt", "POINT"];
    first.extend(common);
    run(&first);
    let mut second = vec!["-f", "OpenFileGDB", "-update", &gdb_s, &b, "-nln", "inside_lines", "-nlt", "LINESTRING"];
    second.extend(common);
    second.extend(["-lco", "FEATURE_DATASET=Transport"]);
    run(&second);
    let listed = list(&gdb).unwrap();
    let items: Vec<_> = listed.items.iter().map(|i| (i.name.as_str(), i.kind, i.dataset.as_deref())).collect();
    assert_eq!(
        items,
        [("Transport", "featureDataset", None), ("root_points", "featureClass", None), ("inside_lines", "featureClass", Some("Transport"))]
    );
    let read = read_dir(&gdb, None).unwrap();
    assert_eq!(read.feature_datasets, [("inside_lines".to_string(), "Transport".to_string())]);
}

/// Looking for network tables stays linear however many rows the catalog and `GDB_Items` repeat,
/// as a damaged or crafted row index can (#4514); the generous wall-clock bound guards against a
/// quadratic regression without flaking on loaded debug runners.
#[test]
fn network_tables_are_found_quickly_however_many_rows_name_them() {
    let row = |name: &'static str, path: &'static str, kind: &'static str| {
        vec![V::Text(Some(name)), V::Text(Some(path)), V::Text(Some(kind)), V::Text(Some("<DETableInfo/>"))]
    };
    let fields = [F::Oid, F::Text("Name"), F::Text("Path"), F::Text("Type"), F::Text("Definition")];
    let items: Vec<Vec<V>> = (0..20_000)
        .map(|_| row("ND_1_DirtyAreas", "\\Other\\ND_1_DirtyAreas", ""))
        .chain([row("Net", "\\Roads\\Net", NETWORK_DATASET)])
        .collect();
    let (items_t, items_x) = table(0, &fields, &items);
    let names = ["GDB_SystemCatalog", "GDB_Items"]
        .into_iter()
        .chain(std::iter::repeat_n("ND_1_DirtyAreas", 10_000))
        .chain(std::iter::repeat_n("N_1_Desc", 10_000));
    let catalog: Vec<Vec<V>> = names.map(|n| vec![V::Text(Some(n)), V::Int(Some(0))]).collect();
    let (t, x) = table(0, &[F::Oid, F::Text("Name"), F::Int("FileFormat")], &catalog);
    let dir = tempfile::tempdir().unwrap();
    let write = |file: &str, bytes: &[u8]| std::fs::write(dir.path().join(file), bytes).unwrap();
    write("a00000001.gdbtable", &t);
    write("a00000001.gdbtablx", &x);
    write("a00000002.gdbtable", &items_t);
    write("a00000002.gdbtablx", &items_x);
    let start = std::time::Instant::now();
    let listed = list(dir.path()).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(60), "{:?}", start.elapsed());
    // N_1_Desc is the network's; ND_1_DirtyAreas, in another dataset, isn't.
    assert_eq!(listed.internal.len(), 10_000);
    assert_eq!(listed.entries.len(), MAX_TABLES);
}

/// Non-layer catalog items (empty feature datasets, network datasets, topologies) past `MAX_TABLES`
/// are counted and reported with `DroppedOverLimit`; within the limit, nothing is reported (#4514).
#[test]
fn catalog_items_past_the_limit_are_counted_and_said() {
    let fields = [F::Oid, F::Text("Name"), F::Text("Path"), F::Text("Type"), F::Text("Definition")];
    let make_gdb = |count: usize| {
        let rows: Vec<Vec<V>> = (0..count)
            .map(|_| vec![V::Text(Some("Topo")), V::Text(Some("\\Topo")), V::Text(Some("")), V::Text(Some("<DETopology/>"))])
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let gdb = dir.path().join("many.gdb");
        std::fs::create_dir(&gdb).unwrap();
        for (file, bytes) in geodatabase(vec![("GDB_Items", table(0, &fields, &rows))]) {
            std::fs::write(gdb.join(file), bytes).unwrap();
        }
        (dir, gdb)
    };

    let (_clean_dir, clean_gdb) = make_gdb(MAX_TABLES);
    let clean = list(&clean_gdb).unwrap();
    assert_eq!(clean.items.len(), MAX_TABLES);
    assert!(clean.items_past_limit.is_none());

    let (_over_dir, over_gdb) = make_gdb(MAX_TABLES + 3);
    let over = list(&over_gdb).unwrap();
    assert_eq!(over.items.len(), MAX_TABLES);
    let (cut, note) = over.items_past_limit.expect("items past limit must be reported");
    assert_eq!(cut, 3);
    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit));
    assert!(note.text.contains("3 catalog items past the first 512"), "{}", note.text);

    // Distinct empty feature datasets past `MAX_TABLES` are also counted and reported.
    let empty_items: Vec<Item> = (0..MAX_TABLES + 2)
        .map(|i| Item {
            name: format!("DS_{i:04}"),
            wkid: None,
            measures: None,
            root: "DEFeatureDataset".to_string(),
            dataset: None,
            network: false,
        })
        .collect();
    let lookup = Lookup::new(&empty_items);
    let (kept, past) = catalog_items("many", &[], &empty_items, &lookup);
    assert_eq!(kept.len(), MAX_TABLES);
    let (cut, note) = past.expect("empty feature datasets past limit must be reported");
    assert_eq!(cut, 2);
    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit));
    assert!(note.text.contains("DS_0512") && note.text.contains("DS_0513"), "{}", note.text);
}
