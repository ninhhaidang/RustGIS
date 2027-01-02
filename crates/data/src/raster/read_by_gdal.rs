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

/// A float colour raster with whole-number colours is written as bytes: its opaque alpha, 1, is
/// GDAL's opaque 255.
#[test]
fn gdal_reads_a_float_alpha_written_as_bytes_as_opaque() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let utm = SYSTEMS[1];
    let colours = |alpha: f32| vec![vec![10.0, 20.0], vec![40.0; 2], vec![50.0; 2], vec![alpha, 0.0]];
    let of = |alpha, data_type| raster((2, 1), colours(alpha), utm, None, ColorHint::Rgb { alpha: true }, data_type);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("float.tif");
    let float = of(1.0, PixelType::Float32);
    for file in [geotiff::write(&float, 0).unwrap(), cogwrite::write(&float, 0).unwrap()] {
        std::fs::write(&path, file).unwrap();
        let found = differences(&path, &of(255.0, PixelType::UInt8), utm.1, &[0, 1, 2, 3], PixelType::UInt8, None);
        assert_eq!(found, Vec::<String>::new());
    }
}

/// An 8- or 16-bit raster that holds fractions (#6505) is written as floats: GDAL reads every
/// 10.5, and the opaque 255 of the alpha as the 1 a float file has.
#[test]
fn gdal_reads_the_fractions_of_a_whole_number_raster() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let utm = SYSTEMS[1];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fractions.tif");
    for data_type in [PixelType::UInt8, PixelType::UInt16] {
        for (bands, color) in [(1, ColorHint::Gray), (3, ColorHint::Rgb { alpha: false }), (4, ColorHint::Rgb { alpha: true })] {
            let of = |opaque: f32, data_type| {
                let mut cells = vec![vec![10.5, 20.0], vec![40.0; 2], vec![50.0; 2], vec![opaque, 0.0]];
                cells.truncate(bands);
                raster((2, 1), cells, utm, None, color.clone(), data_type)
            };
            let opaque = if data_type == PixelType::UInt16 { 65_535.0 } else { 255.0 };
            let (r, written) = (of(opaque, data_type), (0..bands).collect::<Vec<usize>>());
            for file in [geotiff::write(&r, 0).unwrap(), cogwrite::write(&r, 0).unwrap()] {
                std::fs::write(&path, file).unwrap();
                let found = differences(&path, &of(1.0, PixelType::Float32), utm.1, &written, PixelType::Float32, None);
                assert_eq!(found, Vec::<String>::new(), "{data_type:?} {bands}");
            }
        }
    }
}

/// A raster file copied a row of tiles at a time keeps its pixel type, colours and no-data value.
#[test]
fn gdal_reads_a_stream_in_the_source_pixel_type() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let utm = SYSTEMS[1];
    let table: Vec<[u8; 4]> = (0..256u32).map(|i| [i as u8, 255 - i as u8, 7, 255]).collect();
    let cells = |top: f32| (0..6).map(|i| top - i as f32).collect::<Vec<f32>>();
    let cases = [
        (vec![cells(65_534.0)], ColorHint::Gray, PixelType::UInt16, Some(65_535.0)),
        (vec![cells(5.0)], ColorHint::Gray, PixelType::Int16, None),
        (vec![cells(200.0), cells(100.0), cells(50.0)], ColorHint::Rgb { alpha: false }, PixelType::UInt8, None),
        (vec![cells(9.0)], ColorHint::Palette(table), PixelType::UInt8, Some(255.0)),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (i, (bands, color, data_type, nodata)) in cases.into_iter().enumerate() {
        let r = raster((3, 2), bands, utm, nodata, color, data_type);
        let path = dir.path().join(format!("{i}.tif"));
        let mut file = std::fs::File::create(&path).unwrap();
        let mut stream = cogwrite::TileStream::new(&r, 3, 2, cogwrite::Samples::Source, &mut file).unwrap();
        let rows: Vec<&[f32]> = r.bands.iter().map(|b| b.data.as_slice()).collect();
        stream.put_bands(&rows).unwrap();
        stream.finish().unwrap();
        let written: Vec<usize> = (0..r.bands.len()).collect();
        assert_eq!(differences(&path, &r, utm.1, &written, data_type, nodata), Vec::<String>::new(), "case {i}");
    }
}

/// Three Float32 tiles across, including a padded edge, written on several threads.
#[test]
fn gdal_reads_the_parallel_float_stream() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.tif");
    let (w, h) = (1025, 3);
    let data: Vec<f32> = (0..w * h).map(|i| if i % 19 == 0 { -9999.0 } else { i as f32 / 8.0 }).collect();
    let utm = SYSTEMS[1];
    let r = raster((w, h), vec![data], utm, Some(-9999.0), ColorHint::Gray, PixelType::Float32);
    crate::threads::within_share(4, usize::MAX, || {
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut stream = cogwrite::TileStream::new(&r, w, h, cogwrite::Samples::Source, &mut file).unwrap();
        stream.put(&r.bands[0].data).unwrap();
        stream.finish().unwrap();
    });
    assert_eq!(differences(&path, &r, utm.1, &[0], PixelType::Float32, Some(-9999.0)), Vec::<String>::new());
}

/// Compare every pixel with GDAL, then give the in-place decoder only the metadata and one chunk
/// at a time, as a range reader does. The GDAL-dependent case runs on hosts with its CLI.
#[test]
fn packed_wide_geotiffs_agree_with_gdal() {
    use super::{FileRevision, cog};

    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_owned();
    let (source, packed) = (path("source.tif"), path("packed.tif"));
    let system = SYSTEMS[0];
    let (width, height) = (131, 129);
    for (bits, endian, driver, interleave, bands) in [
        (12, "LITTLE", "COG", "PIXEL", 1),
        (15, "LITTLE", "COG", "PIXEL", 3),
        (12, "BIG", "GTiff", "PIXEL", 3),
        (15, "BIG", "GTiff", "BAND", 3),
        (24, "LITTLE", "GTiff", "PIXEL", 1),
        (24, "BIG", "GTiff", "PIXEL", 1),
    ] {
        let max = (1u32 << bits) - 1;
        let values = (0..bands).map(|b| (0..width * height).map(|i| ((i * 253 + b * 1597) & max) as f32).collect()).collect();
        let (source_type, packed_type) = if bits < 16 { (PixelType::UInt16, "UInt16") } else { (PixelType::Int32, "UInt32") };
        let r = raster((width, height), values, system, None, ColorHint::Gray, source_type);
        let options = ExportOptions { data_type: Some(source_type), ..ExportOptions::default() };
        std::fs::write(&source, geotiff::write_all_as(&r, options).unwrap().0).unwrap();
        let nbits = format!("NBITS={bits}");
        let endian = format!("ENDIANNESS={endian}");
        let interleave = format!("INTERLEAVE={interleave}");
        let mut args = vec!["-q", "-of", driver, "-ot", packed_type, "-co", &nbits, "-co", "COMPRESS=DEFLATE"];
        if driver == "COG" {
            args.extend(["-co", "BLOCKSIZE=128"]);
        } else {
            args.extend(["-co", &endian, "-co", &interleave, "-co", "TILED=YES", "-co", "BLOCKXSIZE=128", "-co", "BLOCKYSIZE=128"]);
        }
        args.extend([source.as_str(), packed.as_str()]);
        gdal("gdal_translate", &args);
        let bytes = std::fs::read(&packed).unwrap();
        assert_eq!(&bytes[..2], if endian == "ENDIANNESS=BIG" { b"MM" } else { b"II" });
        let r = geotiff::read(std::io::Cursor::new(&bytes), "packed").unwrap();
        assert_eq!(r.data_type, packed_type);
        for b in 0..bands {
            let xyz = gdal("gdal_translate", &["-q", "-of", "XYZ", "-b", &(b + 1).to_string(), &packed, "/vsistdout/"]);
            let reference = xyz.lines().map(|s| s.split_whitespace().nth(2).unwrap().parse::<f32>().unwrap()).collect::<Vec<_>>();
            let values = &r.bands[b as usize].data;
            assert_eq!(values.len(), reference.len());
            let first_difference = values.iter().zip(reference).position(|(a, b)| *a != b);
            assert_eq!(first_difference, None, "{bits} bits, {endian}, band {b}");
        }
        let mut header = cog::Sparse::default().with_len(bytes.len() as u64);
        for range in geotiff::metadata_ranges(std::io::Cursor::new(&bytes), geotiff::MAX_IFDS).unwrap() {
            header = header.with(range.start, bytes[range.start as usize..range.end as usize].to_vec());
        }
        let cog::Parse::Done(layout) = cog::layout(&header).unwrap() else { panic!("packed GeoTIFF has no in-place layout") };
        let level = &layout.levels[0];
        for (i, (&offset, &count)) in level.offsets.iter().zip(&level.counts).enumerate() {
            let chunk = bytes[offset as usize..(offset + count) as usize].to_vec();
            let tile = cog::decode_tile(&header, &layout, 0, i as u32, chunk.clone()).unwrap();
            let cached = cog::CachedTile::stored(&header, &layout, 0, i as u32, chunk).unwrap();
            let tile_index = i as u32 % level.tiles();
            let x0 = tile_index % level.across() * level.tile_width;
            let y0 = tile_index / level.across() * level.tile_height;
            for (b, band) in tile.iter().enumerate() {
                let source_band = if layout.planar { i / level.tiles() as usize } else { b };
                for y in y0..(y0 + level.tile_height).min(height) {
                    for x in x0..(x0 + level.tile_width).min(width) {
                        let at = ((y - y0) * level.tile_width + x - x0) as usize;
                        let expected = r.bands[source_band].data[(y * width + x) as usize];
                        assert_eq!(band[at], expected);
                        assert_eq!(cached.value(b, at), Some(expected));
                    }
                }
            }
        }
        let revision = FileRevision::of(Path::new(&packed)).unwrap();
        let held = cog::hold_local_level(Path::new(&packed), &revision, &header, &layout, 0)
            .unwrap()
            .into_raster("packed", &packed, &layout, 0, revision)
            .unwrap();
        assert_eq!((held.width, held.height, held.bands.len()), (width, height, bands as usize));
        for (local, whole) in held.bands.iter().zip(r.bands.iter()) {
            assert_eq!(local.data.as_slice(), whole.data.as_slice());
        }
    }
}

#[test]
fn gdal_reads_valid_int16_stream_overview_cells_averaging_to_nodata() {
    if !super::gdal::test_runs().unwrap() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("stream.tif");
    let width = cogwrite::TILE + 2;
    let template = raster((1, 1), vec![vec![0.0]], SYSTEMS[0], Some(0.0), ColorHint::Gray, PixelType::Int16);
    let mut cells = vec![0.0; 2 * width as usize];
    for row in cells.chunks_exact_mut(width as usize) {
        row[..2].copy_from_slice(&[-1.0, 1.0]);
    }
    let mut sink = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
    let mut stream = cogwrite::TileStream::new(&template, width, 2, cogwrite::Samples::Source, &mut sink).unwrap();
    stream.put(&cells).unwrap();
    stream.finish().unwrap();
    std::io::Write::flush(&mut sink).unwrap();
    let path = file.to_str().unwrap();
    let info: Json = serde_json::from_str(&gdal("gdalinfo", &["-json", path])).unwrap();
    assert_eq!(info["bands"][0]["type"], "Int16");
    assert_eq!(info["bands"][0]["noDataValue"].as_f64(), Some(0.0));
    assert_eq!(info["bands"][0]["overviews"][0]["size"], serde_json::json!([width / 2, 1]));
    let xyz = gdal("gdal_translate", &["-q", "-ovr", "0", "-of", "XYZ", path, "/vsistdout/"]);
    let values: Vec<_> = xyz.lines().map(|line| line.split_whitespace().nth(2).unwrap().parse::<i16>().unwrap()).collect();
    let mut expected = vec![0; (width / 2) as usize];
    expected[0] = 1;
    assert_eq!(values, expected);
}
