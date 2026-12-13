//! GeoTIFFs in a zip (#3886): named when a zip's reader leaves them out.

use rustgis_data::io::{CsvOptions, read_zip_layers};
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

fn tiff(fill: f32) -> Vec<u8> {
    let transform = GeoTransform { origin_x: 10.0, origin_y: 20.0, pixel_width: 0.5, pixel_height: -0.5 };
    let r = Raster::new("m", 4, 3, vec![vec![fill; 12]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    geotiff::write(&r, 0).unwrap()
}

fn zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let entries: Vec<(String, Vec<u8>)> = entries.iter().map(|(n, b)| (n.to_string(), b.clone())).collect();
    rustgis_data::zip::write(&entries).unwrap()
}

#[test]
fn a_zip_with_only_geotiffs_names_them() {
    let bytes = zip(&[("a/x.tif", tiff(1.0)), ("a/y.tif", tiff(2.0)), ("legend.txt", b"a legend".to_vec())]);
    let e = read_zip_layers("t.zip", &bytes, &CsvOptions::default()).map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("2 GeoTIFF members not added (a/x.tif, a/y.tif)"), "{e}");
    assert!(e.contains(r#"name one with "layer", such as a/x.tif"#), "{e}");
}

#[test]
fn a_geotiff_left_out_beside_layers_is_a_loss_and_a_zip_without_one_says_nothing() {
    let csv = b"id,x,y\n1,1,2\n".to_vec();
    let with = zip(&[("p.csv", csv.clone()), ("d/m.tif", tiff(1.0))]);
    let layers = read_zip_layers("t.zip", &with, &CsvOptions { x: Some("x".into()), y: Some("y".into()), ..Default::default() }).unwrap();
    let note = layers[0].report.messages.iter().find(|n| n.loss == Some(LossCode::DroppedFeature)).unwrap();
    assert!(note.text.contains("1 GeoTIFF member not added (d/m.tif)"), "{}", note.text);
    let clean = zip(&[("p.csv", csv)]);
    let layers = read_zip_layers("t.zip", &clean, &CsvOptions { x: Some("x".into()), y: Some("y".into()), ..Default::default() }).unwrap();
    assert!(layers[0].report.messages.iter().all(|n| !n.text.contains("GeoTIFF")));
}

use rustgis_data::io::read_zip_geotiff;

/// Noise does not deflate, so `zip::write` keeps that member stored; a constant one is deflated.
fn noisy() -> Vec<u8> {
    let mut x = 12345u32;
    let cells: Vec<f32> = (0..64 * 64)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as f32
        })
        .collect();
    let transform = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
    let r = Raster::new("n", 64, 64, vec![cells], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    geotiff::write(&r, 0).unwrap()
}

#[test]
fn a_stored_and_a_deflated_member_read_like_the_unzipped_file() {
    let (flat, rough) = (tiff(7.0), noisy());
    let bytes = zip(&[("d/flat.tif", flat.clone()), ("d/rough.tif", rough.clone())]);
    for (want, file) in [("d/flat.tif", flat), ("d/rough.tif", rough)] {
        let m = read_zip_geotiff("t.zip", &bytes, want).unwrap();
        let direct = geotiff::read(std::io::Cursor::new(&file), "x").unwrap();
        assert_eq!((m.raster.width, m.raster.height, m.raster.transform), (direct.width, direct.height, direct.transform));
        assert_eq!(m.raster.bands[0].data, direct.bands[0].data);
        assert_eq!(m.raster.source.as_deref(), Some(format!("t.zip/{want}").as_str()));
        assert_eq!(m.bytes.as_slice(), file.as_slice());
    }
}

#[test]
fn an_aux_xml_in_the_zip_is_applied_as_a_sidecar_is() {
    let pam =
        br#"<PAMDataset><PAMRasterBand band="1"><Description>Mean</Description><NoDataValue>7</NoDataValue></PAMRasterBand></PAMDataset>"#;
    let bytes = zip(&[("d/m.tif", tiff(7.0)), ("d/m.tif.aux.xml", pam.to_vec())]);
    let m = read_zip_geotiff("t.zip", &bytes, "d/m.tif").unwrap();
    assert_eq!(m.raster.nodata, Some(7.0));
    assert_eq!(m.raster.bands[0].name, "Mean");
    // A project keeps the file as the zip held it, and the sidecar's settings are for this session.
    assert_eq!(m.bytes.as_slice(), tiff(7.0).as_slice());
    assert!(session_only(&m, "d/m.tif.aux.xml"), "{:?}", m.raster.lost);
    // No sidecar, nothing said.
    let plain = read_zip_geotiff("t.zip", &zip(&[("d/m.tif", tiff(7.0))]), "d/m.tif").unwrap();
    assert_eq!(plain.raster.nodata, None);
    assert!(plain.raster.lost.is_empty());
}

#[test]
fn an_ovr_and_a_world_file_in_the_zip_are_named_not_read() {
    let bytes = zip(&[("d/m.tif", tiff(1.0)), ("d/m.tif.ovr", vec![1, 2, 3]), ("d/m.tfw", b"1\n0\n0\n-1\n0\n0\n".to_vec())]);
    let m = read_zip_geotiff("t.zip", &bytes, "d/m.tif").unwrap();
    let said = |name: &str| {
        m.raster
            .lost
            .iter()
            .filter(|n| n.loss == Some(LossCode::DroppedArchivedSidecar) && n.text.contains(name))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    // Unzipping and adding the GeoTIFF by itself reads a world file: said so, for it alone.
    let world = said("d/m.tfw");
    assert_eq!(world.len(), 1, "{world:?}");
    assert!(world[0].contains("not read; unzip it and add the GeoTIFF by itself") && !world[0].contains(".ovr"), "{}", world[0]);
    // It doesn't read an external `.tif.ovr`: not offered as a way to use it.
    let ovr = said("d/m.tif.ovr");
    assert_eq!(ovr.len(), 1, "{ovr:?}");
    assert!(ovr[0].contains("aren't read for a GeoTIFF added by itself either") && !ovr[0].contains("d/m.tfw"), "{}", ovr[0]);
    assert!(!ovr[0].contains("unzip it and add"), "{}", ovr[0]);
}

#[test]
fn a_member_is_found_by_its_file_name_only_when_that_is_unique() {
    let bytes = zip(&[("a/m.tif", tiff(1.0)), ("b/m.tif", tiff(2.0)), ("b/n.tif", tiff(3.0)), ("__MACOSX/b/._n.tif", vec![0])]);
    assert_eq!(read_zip_geotiff("t.zip", &bytes, "N.tif").unwrap().raster.bands[0].data[0], 3.0);
    let e = read_zip_geotiff("t.zip", &bytes, "m.tif").map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("'m.tif' is in 2 places in the archive; give its path: a/m.tif, b/m.tif"), "{e}");
    let e = read_zip_geotiff("t.zip", &bytes, "z.tif").map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("no GeoTIFF member 'z.tif' (GeoTIFF members: a/m.tif, b/m.tif, b/n.tif)"), "{e}");
}

#[test]
fn damaged_and_hostile_archives_are_errors_not_panics() {
    let bytes = zip(&[("d/m.tif", tiff(1.0))]);
    for n in 0..bytes.len() {
        let _ = read_zip_geotiff("t.zip", &bytes[..n], "d/m.tif");
    }
    assert!(read_zip_geotiff("t.zip", b"not a zip", "m.tif").is_err());
    assert!(read_zip_geotiff("t.zip", &bytes, "").is_err());
    // A member that isn't a GeoTIFF is refused by the reader, naming nothing else.
    let junk = zip(&[("d/m.tif", vec![0; 64])]);
    assert!(read_zip_geotiff("t.zip", &junk, "d/m.tif").is_err());
    // A central directory that says the member is larger than the budget allows is refused
    // before anything is inflated: the uncompressed size field sits at offset 24 of its record.
    let mut lying = bytes.clone();
    let at = lying.windows(4).position(|w| w == [0x50, 0x4B, 0x01, 0x02]).unwrap();
    lying[at + 24..at + 28].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    let e = read_zip_geotiff("t.zip", &lying, "d/m.tif").map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("too large"), "{e}");
}

#[test]
fn member_names_in_notices_are_bounded_and_clean() {
    let long = format!("{}.tif", "n".repeat(300));
    let control = "a\u{1b}[31mb\nc.tif";
    let bytes = zip(&[(long.as_str(), tiff(1.0)), (control, tiff(2.0))]);
    let e = read_zip_layers("t.zip", &bytes, &CsvOptions::default()).map(|_| ()).unwrap_err().to_string();
    assert!(!e.chars().any(char::is_control), "{e:?}");
    assert!(e.contains(&format!("{}…", "n".repeat(80))) && !e.contains(&"n".repeat(81)), "{e}");
    assert!(e.contains("a[31mbc.tif"), "{e}");
    // The name asked for is bounded too, and more than 20 members are counted.
    let e = read_zip_geotiff("t.zip", &bytes, &format!("{}.tif", "q".repeat(300))).map(|_| ()).unwrap_err().to_string();
    assert!(e.contains(&format!("'{}…'", "q".repeat(80))), "{e}");
    let many: Vec<(String, Vec<u8>)> = (0..25).map(|i| (format!("m{i:02}.tif"), vec![0])).collect();
    let many = rustgis_data::zip::write(&many).unwrap();
    let e = read_zip_layers("t.zip", &many, &CsvOptions::default()).map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("25 GeoTIFF members not added (m00.tif") && e.contains("m19.tif, and 5 more)"), "{e}");
}

#[test]
fn a_member_named_like_a_path_out_of_the_folder_is_never_used_as_a_path() {
    let bytes = zip(&[("../x.tif", tiff(4.0)), ("a\\b.tif", tiff(5.0))]);
    let m = read_zip_geotiff("t.zip", &bytes, "../x.tif").unwrap();
    assert_eq!((m.raster.bands[0].data[0], m.file_name.as_str()), (4.0, "x.tif"));
    assert_eq!(m.raster.source.as_deref(), Some("t.zip/../x.tif"));
    let m = read_zip_geotiff("t.zip", &bytes, "a\\b.tif").unwrap();
    assert_eq!(m.raster.bands[0].data[0], 5.0);
    // Nothing was written beside the test or above it.
    assert!(!std::path::Path::new("../x.tif").exists() && !std::path::Path::new("x.tif").exists());
}

#[test]
fn a_member_that_inflates_past_what_its_directory_says_is_refused() {
    // 8 MiB of zeros deflate to a few KiB; the central directory says the member holds 1,000.
    let mut bytes = zip(&[("d/m.tif", vec![0; 8 << 20])]);
    let at = bytes.windows(4).position(|w| w == [0x50, 0x4B, 0x01, 0x02]).unwrap();
    assert!(bytes.len() < 1 << 20);
    bytes[at + 24..at + 28].copy_from_slice(&1000u32.to_le_bytes());
    let e = read_zip_geotiff("t.zip", &bytes, "d/m.tif").map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("is damaged"), "{e}");
}

const NODATA: &[u8] = br#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>-1</NoDataValue></PAMRasterBand></PAMDataset>"#;

/// A 2 × 2 TIFF of `C` samples, placed at (10, 50) in 0.5° cells, with the GeoTIFF `keys` given.
fn placed<C: tiff::encoder::colortype::ColorType>(data: &[C::Inner], keys: &[u16]) -> Vec<u8>
where
    [C::Inner]: tiff::encoder::TiffValue,
{
    use tiff::encoder::TiffEncoder;
    use tiff::tags::Tag;
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut enc = TiffEncoder::new(&mut out).unwrap();
        let mut img = enc.new_image::<C>(2, 2).unwrap();
        let e = img.encoder();
        e.write_tag(Tag::ModelPixelScaleTag, &[0.5f64, 0.5, 0.0][..]).unwrap();
        e.write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 10.0, 50.0, 0.0][..]).unwrap();
        e.write_tag(Tag::GeoKeyDirectoryTag, keys).unwrap();
        img.write_data(data).unwrap();
    }
    out.into_inner()
}

const WGS84: [u16; 12] = [1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326];

fn session_only(m: &rustgis_data::io::ZipGeoTiff, sidecar: &str) -> bool {
    let said = format!("{sidecar}: its settings apply to this session only; the project keeps the GeoTIFF as it is in the zip");
    m.raster.lost.iter().any(|n| n.text.contains(&said) && n.loss == Some(LossCode::DroppedArchivedSidecar))
}

#[test]
fn the_project_keeps_a_member_as_the_zip_held_it_whatever_its_type_or_system() {
    use tiff::encoder::colortype::{Gray32Float, GrayI16};
    let unnamed = [1u16, 1, 0, 1, 1025, 0, 1, 1];
    let files = [
        placed::<GrayI16>(&[1, 2, 3, 4], &WGS84),
        placed::<Gray32Float>(&[1.0, 2.0, 3.0, 4.0], &unnamed),
        placed::<Gray32Float>(&[1.0, 2.0, 3.0, 4.0], &WGS84),
    ];
    for file in files {
        let zipped = zip(&[("m.tif", file.clone()), ("m.tif.aux.xml", NODATA.to_vec())]);
        let m = read_zip_geotiff("t.zip", &zipped, "m.tif").unwrap();
        assert_eq!(m.raster.nodata, Some(-1.0));
        assert_eq!(m.bytes.as_slice(), file.as_slice());
        assert!(session_only(&m, "m.tif.aux.xml"), "{:?}", m.raster.lost);
    }
    // Without a sidecar there is nothing to say.
    let m = read_zip_geotiff("t.zip", &zip(&[("m.tif", tiff(1.0))]), "m.tif").unwrap();
    assert!(m.raster.lost.iter().all(|n| !n.text.contains("session only")), "{:?}", m.raster.lost);
}

#[test]
fn the_first_sidecar_that_parses_is_used_and_a_skipped_one_is_named() {
    let (long, short) = ("m.tif.aux.xml", "m.aux.xml");
    let xml = |nodata: &str| {
        format!(r#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>{nodata}</NoDataValue></PAMRasterBand></PAMDataset>"#).into_bytes()
    };
    let read = |entries: &[(&str, Vec<u8>)]| {
        let mut all = vec![("m.tif", tiff(1.0))];
        all.extend(entries.iter().map(|(n, b)| (*n, b.clone())));
        read_zip_geotiff("t.zip", &zip(&all), "m.tif").unwrap().raster
    };
    // Both fine: x.tif.aux.xml first, as GDAL reads it.
    let both = read(&[(long, xml("5")), (short, xml("6"))]);
    assert_eq!(both.nodata, Some(5.0));
    // The first isn't XML: the second is read, and the first is named.
    let second = read(&[(long, b"not xml".to_vec()), (short, xml("6"))]);
    assert_eq!(second.nodata, Some(6.0));
    assert!(
        second
            .lost
            .iter()
            .any(|n| n.text.contains("m.tif.aux.xml: it doesn't read as XML") && n.text.contains("left out, m.aux.xml read instead")),
        "{:?}",
        second.lost
    );
    // Neither parses: nothing is applied, and both are named.
    let neither = read(&[(long, b"not xml".to_vec()), (short, vec![0xff, 0xfe])]);
    assert_eq!(neither.nodata, None);
    assert!(
        neither
            .lost
            .iter()
            .any(|n| n.text.contains("m.tif.aux.xml: it doesn't read as XML") && n.text.contains("m.aux.xml: it isn't UTF-8 text")),
        "{:?}",
        neither.lost
    );
}

#[test]
fn a_sidecar_that_only_places_the_raster_is_session_only_too_and_one_that_says_nothing_is_not() {
    let read = |pam: &str| {
        let zipped = zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", pam.as_bytes().to_vec())]);
        read_zip_geotiff("t.zip", &zipped, "m.tif").unwrap()
    };
    let transform = read("<PAMDataset><GeoTransform>100, 2, 0, 200, 0, -2</GeoTransform></PAMDataset>");
    assert_eq!(transform.raster.transform.origin_x, 100.0);
    assert!(session_only(&transform, "m.tif.aux.xml"), "{:?}", transform.raster.lost);
    let system = read("<PAMDataset><SRS>EPSG:3857</SRS></PAMDataset>");
    assert_eq!(system.raster.crs, Crs::WebMercator);
    assert!(session_only(&system, "m.tif.aux.xml"), "{:?}", system.raster.lost);
    // Nothing the reader applies: nothing to say.
    let nothing = read("<PAMDataset></PAMDataset>");
    assert!(nothing.raster.lost.iter().all(|n| !n.text.contains("session only")), "{:?}", nothing.raster.lost);
}

/// `zipped` with the size its central directory gives for `name` made 1,000, so that the member
/// inflates past it and is refused as damaged.
fn damaged(mut zipped: Vec<u8>, name: &str) -> Vec<u8> {
    let at = (0..zipped.len().saturating_sub(46))
        .find(|&i| zipped[i..i + 4] == [0x50, 0x4B, 0x01, 0x02] && zipped[i + 46..].starts_with(name.as_bytes()))
        .unwrap();
    zipped[at + 24..at + 28].copy_from_slice(&1000u32.to_le_bytes());
    zipped
}

#[test]
fn a_fallback_sidecar_is_not_inflated_when_the_preferred_one_parses() {
    let good = br#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>5</NoDataValue></PAMRasterBand></PAMDataset>"#;
    // The fallback holds 8 MiB of zeros that its directory says are 1,000 bytes: refused if inflated.
    let zipped = damaged(zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", good.to_vec()), ("m.aux.xml", vec![0; 8 << 20])]), "m.aux.xml");
    let m = read_zip_geotiff("t.zip", &zipped, "m.tif").unwrap();
    assert_eq!(m.raster.nodata, Some(5.0));
    assert!(m.raster.lost.iter().all(|n| !n.text.contains("m.aux.xml")), "{:?}", m.raster.lost);
    // With the preferred one invalid, the fallback is taken out, found damaged, and named: no error.
    let zipped =
        damaged(zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", b"not xml".to_vec()), ("m.aux.xml", vec![0; 8 << 20])]), "m.aux.xml");
    let m = read_zip_geotiff("t.zip", &zipped, "m.tif").unwrap();
    assert_eq!(m.raster.nodata, None);
    assert!(m.raster.lost.iter().any(|n| n.text.contains("m.tif.aux.xml") && n.text.contains("m.aux.xml")), "{:?}", m.raster.lost);
}

#[test]
fn the_pam_limit_holds_for_each_sidecar_not_for_its_namesakes_together() {
    // 9 MiB each: within the 16 MiB a sidecar may hold, past it together. The last of two
    // members with one name is the one read.
    let big = |nodata: &str| {
        format!(
            r#"<PAMDataset>{}<PAMRasterBand band="1"><NoDataValue>{nodata}</NoDataValue></PAMRasterBand></PAMDataset>"#,
            " ".repeat(9 << 20)
        )
        .into_bytes()
    };
    let twice = zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", big("5")), ("m.tif.aux.xml", big("7"))]);
    let m = read_zip_geotiff("t.zip", &twice, "m.tif").unwrap();
    assert_eq!(m.raster.nodata, Some(7.0), "{:?}", m.raster.lost);
    // Over 16 MiB: the PAM limit is the reason given, not what's left of the archive.
    let good = br#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>6</NoDataValue></PAMRasterBand></PAMDataset>"#;
    let over = zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", vec![b' '; 17 << 20]), ("m.aux.xml", good.to_vec())]);
    let m = read_zip_geotiff("t.zip", &over, "m.tif").unwrap();
    assert_eq!(m.raster.nodata, Some(6.0));
    assert!(
        m.raster.lost.iter().any(|n| n.text.contains("m.tif.aux.xml") && n.text.contains("16 MiB a member may expand to")),
        "{:?}",
        m.raster.lost
    );
}

#[test]
fn only_the_last_of_same_named_sidecars_is_inflated() {
    // An earlier namesake over the PAM limit doesn't stop the last, which is the one read.
    let good = br#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>7</NoDataValue></PAMRasterBand></PAMDataset>"#;
    let zipped = zip(&[("m.tif", tiff(1.0)), ("m.tif.aux.xml", vec![b' '; 17 << 20]), ("m.tif.aux.xml", good.to_vec())]);
    let m = read_zip_geotiff("t.zip", &zipped, "m.tif").unwrap();
    assert_eq!(m.raster.nodata, Some(7.0), "{:?}", m.raster.lost);
}
