//! A raster written as a GeoTIFF (in strips) or a COG (in tiles) reads back cell for cell, as a
//! property: values that change smoothly, noise, steps, few classes, few shades that change most
//! pixels (classes to the writer, compressed as values), one value, any bit pattern,
//! as bytes, whole numbers and floats, one band or three, narrow and wide (a float row of 1024
//! pixels or more splits its Deflate blocks at the predictor's byte planes), and short last strips
//! and tiles. Writing twice gives the same bytes.
//!
//! Pull requests run a fixed seed; the nightly a new one with more cases. A failure gives its seed
//! and the smallest raster found. To run a seed again, or deeper:
//! `PROPERTY_SEED=7 PROPERTY_CASES=500 cargo test -p rustgis-data --test integration raster_write_round_trip::`.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestRng, TestRunner};
use rustgis_data::raster::{ColorHint, Crs, ExportOptions, GeoTransform, PixelType, Raster, cogwrite, geotiff};
use std::io::Cursor;

/// A number from the environment, else `default`; one set that isn't a whole number (or isn't
/// text) fails, so a typo doesn't run the defaults without a word (#2639).
fn env(name: &str, default: u64) -> u64 {
    match std::env::var(name) {
        Ok(v) => v.trim().parse().unwrap_or_else(|_| panic!("{name}={v:?} isn't a whole number")),
        Err(std::env::VarError::NotPresent) => default,
        Err(e) => panic!("{name}: {e}"),
    }
}

/// How a raster's values run.
#[derive(Clone, Copy, Debug)]
enum Values {
    /// A surface plus a little noise of `noise` units.
    Smooth { noise: u32 },
    /// Every value drawn alone.
    Noise,
    /// Flat areas with steps between them.
    Steps,
    /// A few class codes in patches.
    Classes(u8),
    /// A few whole numbers that change most pixels, as a hillshade of gentle terrain.
    Shades,
    /// One value everywhere.
    Constant,
    /// Any bit pattern, NaN and infinities among them (floats only).
    Bits,
}

#[derive(Clone, Debug)]
struct Case {
    w: u32,
    h: u32,
    values: Values,
    /// The file's pixel type: `None` writes the raster's own (bytes or floats).
    pixel: Option<PixelType>,
    rgb: bool,
    seed: u64,
}

fn case() -> impl Strategy<Value = Case> {
    // Small ones, and wide ones past a 1 MiB strip, whose float rows split at the byte planes.
    let size = prop_oneof![4 => (1u32..80, 1u32..90), 1 => (1024u32..1300, 180u32..260)];
    let values = prop_oneof![
        3 => (0u32..40).prop_map(|noise| Values::Smooth { noise }),
        1 => Just(Values::Noise),
        2 => Just(Values::Steps),
        2 => (2u8..12).prop_map(Values::Classes),
        2 => Just(Values::Shades),
        1 => Just(Values::Constant),
        1 => Just(Values::Bits),
    ];
    let pixel = prop_oneof![
        3 => Just(None),
        1 => Just(Some(PixelType::UInt16)),
        1 => Just(Some(PixelType::Int16)),
        1 => Just(Some(PixelType::Int32)),
        1 => Just(Some(PixelType::Float64)),
    ];
    (size, values, pixel, any::<bool>(), any::<u64>()).prop_map(|((w, h), values, pixel, rgb, seed)| Case {
        w,
        h,
        values,
        pixel,
        rgb: rgb && pixel.is_none(),
        seed,
    })
}

/// The case's bands: whole numbers in 0–255 for colour, in the pixel type's range for a whole
/// number type, floats otherwise.
fn raster(c: &Case) -> Raster {
    let mut rng = c.seed | 1;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let (w, h) = (c.w as usize, c.h as usize);
    let whole = c.rgb || matches!(c.pixel, Some(PixelType::UInt16 | PixelType::Int16 | PixelType::Int32));
    let (lo, hi) = match c.pixel {
        _ if c.rgb => (0.0, 255.0),
        Some(PixelType::UInt16) => (0.0, 65535.0),
        Some(PixelType::Int16) => (-32768.0, 32767.0),
        Some(PixelType::Int32) => (-1e6, 1e6),
        _ => (-500.0, 3000.0),
    };
    let bands = if c.rgb { 3 } else { 1 };
    let mut out = Vec::new();
    for b in 0..bands {
        let mut band = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f64, y as f64 + 7.0 * b as f64);
                let v = match c.values {
                    Values::Smooth { noise } => {
                        let n = (next() % (u64::from(noise) * 2 + 1)) as f64 - f64::from(noise);
                        lo + (hi - lo) * (0.5 + 0.4 * (fx / 37.0).sin() * (fy / 23.0).cos()) + n / 7.0
                    }
                    Values::Noise => lo + (hi - lo) * (next() % 1_000_003) as f64 / 1_000_003.0,
                    Values::Steps => lo + ((x / 17 + y / 11) % 9) as f64 * (hi - lo) / 9.0,
                    Values::Classes(k) => f64::from(((x / 13 + (y / 7) * 3 + (x * y) / 101) % usize::from(k)) as u8 + 1),
                    Values::Shades => ((fx / 9.0).sin() * (fy / 7.0).cos() * 20.0 + 30.0).round(),
                    Values::Constant => lo + (hi - lo) / 3.0,
                    Values::Bits => {
                        let v = f64::from(f32::from_bits(next() as u32));
                        if whole { lo } else { v }
                    }
                };
                // Whole numbers never -0: a whole number type has none.
                band.push(if whole { (v.round().clamp(lo, hi) + 0.0) as f32 } else { v as f32 });
            }
        }
        out.push(band);
    }
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let (color, data_type) = if c.rgb { (ColorHint::Rgb { alpha: false }, "UInt8") } else { (ColorHint::Gray, "Float32") };
    let data_type = if !c.rgb && matches!(c.values, Values::Classes(_) | Values::Shades) { "UInt8" } else { data_type };
    Raster::new("t", c.w, c.h, out, gt, Crs::from_epsg(32617).expect("UTM 17N"), None, color, data_type).expect("raster")
}

/// The first cell of `got` that differs from `want`'s, bit for bit (non-finite cells write as NaN).
fn differs(want: &Raster, got: &Raster) -> Option<String> {
    if (got.width, got.height, got.bands.len()) != (want.width, want.height, want.bands.len()) {
        return Some(format!(
            "{}×{}×{} read back as {}×{}×{}",
            want.width,
            want.height,
            want.bands.len(),
            got.width,
            got.height,
            got.bands.len()
        ));
    }
    for (bi, (a, b)) in want.bands.iter().zip(&got.bands).enumerate() {
        for (i, (x, y)) in a.data.iter().zip(&b.data).enumerate() {
            if x.to_bits() != y.to_bits() && !(!x.is_finite() && y.is_nan()) {
                return Some(format!("band {bi} cell {i}: wrote {x}, read {y}"));
            }
        }
    }
    None
}

/// `bytes` read back as a GeoTIFF, checked against `r`.
fn read_back(what: &str, bytes: &[u8], r: &Raster) -> Result<(), TestCaseError> {
    let back = geotiff::read(Cursor::new(bytes), "back").map_err(|e| TestCaseError::fail(format!("{what}: {e}")))?;
    match differs(r, &back) {
        Some(d) => Err(TestCaseError::fail(format!("{what}: {d}"))),
        None => Ok(()),
    }
}

#[test]
fn rasters_read_back_as_written() {
    let seed = env("PROPERTY_SEED", 1);
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let cases = env("PROPERTY_CASES", 32);
    let cases = u32::try_from(cases).unwrap_or_else(|_| panic!("PROPERTY_CASES={cases} is past {}", u32::MAX));
    let config = Config { cases, failure_persistence: None, ..Config::default() };
    let mut runner = TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &bytes));
    let result = runner.run(&case(), |c| {
        let r = raster(&c);
        let options = ExportOptions { data_type: c.pixel, nodata: None };
        let strips = geotiff::write_all_as(&r, options).map_err(|e| TestCaseError::fail(format!("GeoTIFF: {e}")))?.0;
        read_back("GeoTIFF", &strips, &r)?;
        let again = geotiff::write_all_as(&r, options).map_err(|e| TestCaseError::fail(format!("GeoTIFF: {e}")))?.0;
        prop_assert!(strips == again, "the GeoTIFF's bytes differ from one write to the next");
        let tiles = cogwrite::write_as(&r, 0, options).map_err(|e| TestCaseError::fail(format!("COG: {e}")))?.0;
        read_back("COG", &tiles, &r)?;
        Ok(())
    });
    if let Err(e) = result {
        panic!("PROPERTY_SEED={seed}: {e}");
    }
}

#[test]
fn nonfinite_bits_read_back_as_nan() {
    let c = Case { w: 1, h: 1, values: Values::Bits, pixel: None, rgb: false, seed: 0x70f4_785b_cacd_8ddb };
    let r = raster(&c);
    assert!(r.bands[0].data[0].is_infinite(), "seed should exercise an infinity");
    let options = ExportOptions { data_type: c.pixel, nodata: None };
    let strips = geotiff::write_all_as(&r, options).expect("GeoTIFF").0;
    read_back("GeoTIFF", &strips, &r).expect("GeoTIFF read back");
    let tiles = cogwrite::write_as(&r, 0, options).expect("COG").0;
    read_back("COG", &tiles, &r).expect("COG read back");
}
