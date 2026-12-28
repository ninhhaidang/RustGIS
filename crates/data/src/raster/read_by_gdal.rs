//! GeoTIFFs and COGs read by GDAL: reading a file back with our own reader can't show a cell, a
//! system or a no-data value that only RustGIS finds.
use super::cogwrite::{self, ExportOptions, Flavour, PixelType};
use super::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use serde_json::Value as Json;
use std::path::Path;

/// Systems, the longitude and latitude of a raster's top-left corner in each, and a cell's size:
/// degrees; metres; metres with the northing first in EPSG's definition; feet; and the web maps'.
const SYSTEMS: [(Crs, [f64; 2], f64); 5] = [
    (Crs::LonLat, [8.5, 47.25], 0.001),
    (Crs::Epsg(32632), [8.5, 47.25], 30.0),
    (Crs::Epsg(3035), [8.5, 47.25], 30.0),
    (Crs::Epsg(2263), [-74.5, 40.25], 10.0),
    (Crs::WebMercator, [8.5, 47.25], 30.0),
];

/// A raster of `width` by `height` cells whose cells are twice as wide as high, so that a swapped
/// size or side shows.
fn raster(
    (width, height): (u32, u32),
    bands: Vec<Vec<f32>>,
    (crs, [lon, lat], cell): (Crs, [f64; 2], f64),
    nodata: Option<f64>,
    color: ColorHint,
    data_type: PixelType,
) -> Raster {
    let corner = crs.transformer().unwrap().from_lonlat(super::Coord::new(lon, lat)).unwrap();
    let transform = GeoTransform { origin_x: corner.x, origin_y: corner.y, pixel_width: 2.0 * cell, pixel_height: -cell };
    Raster::new("grid", width, height, bands, transform, crs, nodata, color, data_type.name()).unwrap()
}

/// Runs one of GDAL's programs, giving what it prints.
fn gdal(program: &str, args: &[&str]) -> String {
    let out = std::process::Command::new(crate::source::gdal::program(program).unwrap()).args(args).output().unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

/// What differs between `file` as GDAL reads it and `of`'s bands `written`, in `data_type`.
fn differences(file: &Path, of: &Raster, corner: [f64; 2], written: &[usize], data_type: PixelType, nodata: Option<f64>) -> Vec<String> {
    let wrong = std::cell::RefCell::new(Vec::new());
    let check = |what: &str, got: &Json, expected: Json| {
        if *got != expected {
            wrong.borrow_mut().push(format!("{what} is {got}, not {expected}"));
        }
    };
    let path = file.to_str().unwrap();
    let info: Json = serde_json::from_str(&gdal("gdalinfo", &["-json", path])).unwrap();
    check("the size", &info["size"], [of.width, of.height].into());
    let bands = info["bands"].as_array().unwrap();
    check("the number of bands", &bands.len().into(), written.len().into());
    // GDAL takes the corner out of the system the file names.
    let place = &info["wgs84Extent"]["coordinates"][0][0];
    let near = |at: usize| place[at].as_f64().is_some_and(|v| (v - corner[at]).abs() < 1e-6);
    check("whether the corner is in place", &(near(0) && near(1)).into(), true.into());
    let colors: &[&str] = match (&of.color, written.len()) {
        (ColorHint::Rgb { .. }, _) => &["Red", "Green", "Blue", "Alpha"],
        (ColorHint::Palette(_), _) => &["Palette"],
        (_, 1) => &["Gray"],
        _ => &[],
    };
    for (at, (band, &from)) in bands.iter().zip(written).enumerate() {
        check("the type", &band["type"], if data_type == PixelType::UInt8 { "Byte" } else { data_type.name() }.into());
        check("the no-data value", &band["noDataValue"].as_f64().into(), nodata.into());
        if let Some(color) = colors.get(at) {
            check("the colour", &band["colorInterpretation"], (*color).into());
        }
        if written.len() > 1 && of.color == ColorHint::Gray {
            check("the name", &band["description"], of.bands[from].name.clone().into());
        }
        let cells = gdal("gdal_translate", &["-q", "-of", "XYZ", "-b", &(at + 1).to_string(), path, "/vsistdout/"]);
        let mut cells = cells.lines().map(|line| line.split(' ').map(|v| v.parse::<f64>().unwrap()).collect::<Vec<_>>());
        let mut whole = true;
        for (i, &value) in of.bands[from].data.iter().enumerate() {
            let (col, row) = (i as u32 % of.width, i as u32 / of.width);
            let centre = of.transform.to_world(f64::from(col) + 0.5, f64::from(row) + 0.5);
            let expected = [centre.x, centre.y, if of.is_valid(value) { value.into() } else { nodata.unwrap_or(f64::NAN) }];
            let got = cells.next().unwrap_or_default();
            // A cell without a value is the no-data value, or NaN in a file that gives none.
            let same = got.get(2).is_some_and(|v| *v == expected[2] || (v.is_nan() && expected[2].is_nan()));
            let placed = got.len() == 3 && (got[0] - expected[0]).abs() < 1e-6 && (got[1] - expected[1]).abs() < 1e-6;
            if !placed || !same {
                wrong.borrow_mut().push(format!("band {}, column {col}, row {row} is {got:?}, not {expected:?}", at + 1));
                whole = false;
                break;
            }
        }
        if whole && cells.next().is_some() {
            wrong.borrow_mut().push(format!("band {} has more cells", at + 1));
        }
    }
    wrong.into_inner()
}

/// Writes `of` as a GeoTIFF and a COG, and gives what GDAL finds different in each. `every` writes
/// all the bands of a raster that isn't a colour one, which only a GeoTIFF holds.
fn written(of: &Raster, corner: [f64; 2], every: bool, options: ExportOptions) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let tif = if every { geotiff::write_all_as(of, options) } else { geotiff::write_as(of, 0, options) };
    let mut files = vec![("tif", tif.unwrap())];
    if !every {
        files.push(("cog", cogwrite::write_as(of, 0, options).unwrap()));
    }
    // The layout is the same whatever the pixels: once, for the raster of several tiles.
    if of.width > 512 {
        let mut big = std::io::Cursor::new(Vec::new());
        let (_, summary) = cogwrite::write_to_as(of, 0, options, Flavour::Big, &mut big).unwrap();
        files.push(("big cog", (big.into_inner(), summary)));
    }
    let mut wrong = Vec::new();
    for (kind, (bytes, summary)) in files {
        let path = dir.path().join(format!("{kind}.tif"));
        std::fs::write(&path, bytes).unwrap();
        let found = differences(&path, of, corner, &summary.bands, summary.data_type, options.nodata.or(of.nodata));
        wrong.extend(found.into_iter().map(|w| format!("{kind}, {:?} {} in {:?}: {w}", of.color, summary.data_type.name(), of.crs)));
    }
    wrong
}

fn gray(size: (u32, u32), bands: Vec<Vec<f32>>, system: (Crs, [f64; 2], f64), nodata: Option<f64>, data_type: PixelType) -> Raster {
    raster(size, bands, system, nodata, ColorHint::Gray, data_type)
}

/// A plain GeoTIFF's colour table: its colours, the cells as its indexes, and the no-data value.
#[test]
fn gdal_reads_the_colour_table_we_write() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let table: Vec<[u8; 4]> = (0..256u32).map(|i| [i as u8, 255 - i as u8, 7, 255]).collect();
    let system = SYSTEMS[1];
    let dir = tempfile::tempdir().unwrap();
    for nodata in [None, Some(255.0)] {
        let hole = if nodata.is_some() { f32::NAN } else { 9.0 };
        let r = raster(
            (3, 2),
            vec![vec![0.0, 1.0, 2.0, hole, 254.0, 3.0]],
            system,
            nodata,
            ColorHint::Palette(table.clone()),
            PixelType::UInt8,
        );
        for (name, bytes) in [("one", geotiff::write(&r, 0).unwrap()), ("all", geotiff::write_all(&r).unwrap())] {
            let path = dir.path().join(format!("{name}.tif"));
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(differences(&path, &r, system.1, &[0], PixelType::UInt8, nodata), Vec::<String>::new(), "{name} {nodata:?}");
            let info: Json = serde_json::from_str(&gdal("gdalinfo", &["-json", path.to_str().unwrap()])).unwrap();
            let entries = info["bands"][0]["colorTable"]["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 256);
            // (GDAL gives the no-data value's colour no opacity.)
            for (i, (entry, color)) in entries.iter().zip(&table).enumerate() {
                for channel in 0..3 {
                    assert_eq!(entry[channel], color[channel], "{name} {nodata:?}: colour {i}");
                }
            }
        }
    }
}

#[test]
fn gdal_reads_every_pixel_type_we_write() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let mut wrong = Vec::new();
    let utm = SYSTEMS[1];
    // Each pixel type, with the ends of its range, an empty cell and its no-data value.
    for data_type in PixelType::ALL {
        let (low, high, nodata) = match data_type {
            PixelType::UInt8 => (0.0, 254.0, 255.0),
            PixelType::Int16 => (-32_767.0, 32_767.0, -32_768.0),
            PixelType::UInt16 => (0.0, 65_534.0, 65_535.0),
            PixelType::Int32 => (-16_777_216.0, 16_777_216.0, -2_147_483_648.0),
            PixelType::Float32 | PixelType::Float64 => (-1.1e30, 0.1, -9999.0),
        };
        let cells = vec![low, high, 1.0, f32::NAN, nodata as f32, 2.0];
        let mut r = gray((3, 2), vec![cells.clone(), cells.into_iter().rev().collect()], utm, Some(nodata), data_type);
        for (band, name) in r.bands.iter_mut().zip(["Near & <infrared>", "Größe"]) {
            band.name = name.into();
        }
        let options = ExportOptions { data_type: Some(data_type), nodata: Some(nodata) };
        wrong.extend(written(&r, utm.1, false, options));
        wrong.extend(written(&r, utm.1, true, options));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn gdal_reads_every_system_colour_and_tile_we_write() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let mut wrong = Vec::new();
    let utm = SYSTEMS[1];
    for system in SYSTEMS {
        let r = gray((3, 2), vec![vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]], system, None, PixelType::UInt8);
        wrong.extend(written(&r, system.1, false, ExportOptions::default()));
    }
    // Colour, with and without alpha.
    for alpha in [false, true] {
        let bands = (0..3 + u8::from(alpha)).map(|b| (0..6).map(|i| f32::from(b * 60 + i)).collect()).collect();
        let r = raster((3, 2), bands, utm, None, ColorHint::Rgb { alpha }, PixelType::UInt8);
        wrong.extend(written(&r, utm.1, false, ExportOptions::default()));
    }
    // Bands picked for a colour image: in another order, one twice, and a fourth as its alpha.
    let picked_from =
        gray((3, 2), (0..5u8).map(|b| (0..6).map(|i| f32::from(b * 40 + i)).collect()).collect(), utm, None, PixelType::UInt8);
    let dir = tempfile::tempdir().unwrap();
    for picked in [&[2, 0, 1][..], &[3, 3, 1], &[4, 2, 0, 3]] {
        let path = dir.path().join("picked.tif");
        cogwrite::write_file_rgb(&picked_from, picked, &path).unwrap();
        let drawn = Raster { color: ColorHint::Rgb { alpha: picked.len() == 4 }, ..picked_from.clone() };
        let found = differences(&path, &drawn, utm.1, picked, PixelType::UInt8, None);
        wrong.extend(found.into_iter().map(|w| format!("bands {picked:?} as colour: {w}")));
    }
    // More than a tile each way, and the last ones part full.
    let cells = (0..520 * 515).map(|i| (i % 251) as f32 + 0.5).collect();
    wrong.extend(written(&gray((520, 515), vec![cells], utm, None, PixelType::Float32), utm.1, false, ExportOptions::default()));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
