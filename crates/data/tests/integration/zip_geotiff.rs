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
fn an_ovr_in_the_zip_is_named_not_read_and_a_world_file_is_held_to_the_tags() {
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
    // A GeoTIFF keeps its own tags, as one by itself does, and says the world file differs.
    assert_eq!(said("d/m.tfw"), ["the world file d/m.tfw places it differently from the GeoTIFF's own tags, which are used"]);
    assert_eq!((m.raster.transform.origin_x, m.raster.transform.pixel_width), (10.0, 0.5));
    // It doesn't read an external `.tif.ovr`: not offered as a way to use it.
    let ovr = said("d/m.tif.ovr");
    assert_eq!(ovr.len(), 1, "{ovr:?}");
    assert!(ovr[0].contains("aren't read for a GeoTIFF added by itself either") && !ovr[0].contains("d/m.tfw"), "{}", ovr[0]);
    assert!(!ovr[0].contains("unzip it and add"), "{}", ovr[0]);
}

/// A 2 × 2 grey TIFF without GeoTIFF tags: a scan, which a world file places.
fn untagged() -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype::Gray8};
    let mut out = std::io::Cursor::new(Vec::new());
    TiffEncoder::new(&mut out).unwrap().write_image::<Gray8>(2, 2, &[1, 2, 3, 4]).unwrap();
    out.into_inner()
}

const WGS84_PRJ: &[u8] =
    br#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;

const TFW: &[u8] = b"0.5\n0\n0\n-0.5\n10.25\n49.75\n";

/// A world file in the zip, in any case, and the `.prj` beside it place a GeoTIFF without tags
/// where unzipping it and adding it by itself does, for this session (the project keeps the
/// member as the zip held it). Before #5084 they were named and not read.
#[test]
fn a_world_file_and_prj_in_the_zip_place_an_untagged_tiff_as_unzipped() {
    let (picture, dir) = (untagged(), tempfile::tempdir().unwrap());
    for (name, bytes) in [("m.tif", &picture[..]), ("m.tfw", TFW), ("m.prj", WGS84_PRJ)] {
        std::fs::write(dir.path().join(name), bytes).unwrap();
    }
    let unzipped = rustgis_data::raster::read_path(&dir.path().join("m.tif")).unwrap();
    assert!(unzipped.georeferenced);
    let zipped = zip(&[("d/m.tif", picture.clone()), ("d/M.TFW", TFW.to_vec()), ("d/m.prj", WGS84_PRJ.to_vec())]);
    let m = read_zip_geotiff("t.zip", &zipped, "d/m.tif").unwrap();
    assert!(m.raster.georeferenced, "{:?}", m.raster.lost);
    assert_eq!(format!("{:?}", m.raster.transform), format!("{:?}", unzipped.transform));
    assert_eq!(format!("{:?}", m.raster.crs), format!("{:?}", unzipped.crs));
    assert_eq!(m.bytes.as_slice(), picture.as_slice());
    let session: Vec<&str> =
        m.raster.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedArchivedSidecar)).map(|n| n.text.as_str()).collect();
    assert_eq!(
        session,
        ["d/M.TFW and d/m.prj: the place they give applies to this session only; the project keeps the GeoTIFF as it is in the zip"]
    );
    // A stray empty `.tfw` doesn't hide a good `.wld` (exact or mixed case).
    let stray = zip(&[("m.tif", picture.clone()), ("m.tfw", Vec::new()), ("m.wld", TFW.to_vec()), ("m.prj", WGS84_PRJ.to_vec())]);
    let m = read_zip_geotiff("t.zip", &stray, "m.tif").unwrap();
    assert_eq!(format!("{:?}", m.raster.transform), format!("{:?}", unzipped.transform));
    let stray_mixed = zip(&[("m.tif", picture.clone()), ("m.tfw", Vec::new()), ("M.WLD", TFW.to_vec()), ("m.prj", WGS84_PRJ.to_vec())]);
    let m = read_zip_geotiff("t.zip", &stray_mixed, "m.tif").unwrap();
    assert!(m.raster.georeferenced, "{:?}", m.raster.lost);
    assert_eq!(format!("{:?}", m.raster.transform), format!("{:?}", unzipped.transform));
    // Multiple mixed-case variants of the same world-file name are all tried in order (up to the
    // per-spelling cap; any past the cap are counted with DroppedArchivedSidecar when none parses).
    let mixed_variants = zip(&[("m.tif", picture.clone()), ("M.Tfw", Vec::new()), ("m.TfW", TFW.to_vec()), ("m.prj", WGS84_PRJ.to_vec())]);
    let m = read_zip_geotiff("t.zip", &mixed_variants, "m.tif").unwrap();
    assert!(m.raster.georeferenced, "{:?}", m.raster.lost);
    assert_eq!(format!("{:?}", m.raster.transform), format!("{:?}", unzipped.transform));
    // Five mixed-case variants (none in exact-case world::names): the first four fail and the
    // fifth is skipped with a coded notice.
    let five_failed = zip(&[
        ("m.tif", picture.clone()),
        ("M.TFW", Vec::new()),
        ("M.TFw", Vec::new()),
        ("M.TfW", Vec::new()),
        ("M.Tfw", Vec::new()),
        ("m.TfW", TFW.to_vec()),
        ("m.prj", WGS84_PRJ.to_vec()),
    ]);
    let m = read_zip_geotiff("t.zip", &five_failed, "m.tif").unwrap();
    assert!(!m.raster.georeferenced);
    assert!(
        m.raster.lost.iter().any(|n| {
            n.loss == Some(LossCode::DroppedArchivedSidecar) && n.text == "1 more world-file spelling beside m.tif in the zip was not tried"
        }),
        "{:?}",
        m.raster.lost
    );
    // When an earlier variant parses, nothing past the cap is reported as skipped.
    let five_first_ok = zip(&[
        ("m.tif", picture.clone()),
        ("M.TFW", TFW.to_vec()),
        ("M.TFw", Vec::new()),
        ("M.TfW", Vec::new()),
        ("M.Tfw", Vec::new()),
        ("m.TfW", Vec::new()),
        ("m.prj", WGS84_PRJ.to_vec()),
    ]);
    let m = read_zip_geotiff("t.zip", &five_first_ok, "m.tif").unwrap();
    assert!(m.raster.georeferenced, "{:?}", m.raster.lost);
    assert!(m.raster.lost.iter().all(|n| !n.text.contains("were not tried") && !n.text.contains("was not tried")), "{:?}", m.raster.lost);
    // Without a `.prj` it isn't placed, and says so with DroppedArchivedSidecar; nothing is said of
    // this session.
    let m = read_zip_geotiff("t.zip", &zip(&[("m.tif", picture.clone()), ("m.tfw", TFW.to_vec())]), "m.tif").unwrap();
    assert!(!m.raster.georeferenced);
    assert!(
        m.raster.lost.iter().any(|n| {
            n.loss == Some(LossCode::DroppedArchivedSidecar)
                && n.text
                    == "the world file m.tfw places it, but no .prj beside it says the coordinate system: it opens without coordinates; put a .prj named m.prj in the zip beside it and add it again"
        }),
        "{:?}",
        m.raster.lost
    );
    assert!(m.raster.lost.iter().all(|n| !n.text.contains("session only")), "{:?}", m.raster.lost);
    // A damaged `.prj` is said as the zip's reader says it, with DroppedArchivedSidecar.
    let mut damaged = zip(&[("m.tif", picture.clone()), ("m.tfw", TFW.to_vec()), ("m.prj", WGS84_PRJ.to_vec())]);
    let record = damaged.windows(5).rposition(|w| w == b"m.prj").unwrap() - 46;
    damaged[record + 16] ^= 0xFF;
    let m = read_zip_geotiff("t.zip", &damaged, "m.tif").unwrap();
    assert!(!m.raster.georeferenced);
    assert!(
        m.raster.lost.iter().any(|n| {
            n.loss == Some(LossCode::DroppedArchivedSidecar)
                && n.text
                    == "the world file m.tfw places it, but no .prj beside it says the coordinate system (the .prj file: m.prj is damaged (checksum mismatch)): it opens without coordinates; put a .prj named m.prj in the zip beside it and add it again"
        }),
        "{:?}",
        m.raster.lost
    );
    // One that can't be read is said with DroppedArchivedSidecar, and the scan opens without coordinates.
    let m = read_zip_geotiff("t.zip", &zip(&[("m.tif", picture), ("m.tfw", b"1\n2\n".to_vec()), ("m.prj", WGS84_PRJ.to_vec())]), "m.tif")
        .unwrap();
    assert!(!m.raster.georeferenced);
    assert!(
        m.raster.lost.iter().any(|n| {
            n.loss == Some(LossCode::DroppedArchivedSidecar)
                && n.text == "the world file m.tfw can't be read (a world file holds six numbers, this one 2): it opens without coordinates"
        }),
        "{:?}",
        m.raster.lost
    );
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
    // The middle goes, so the extension stays in sight.
    assert!(e.contains(&format!("{}…{}.tif", "n".repeat(40), "n".repeat(36))) && !e.contains(&"n".repeat(41)), "{e}");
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
fn the_member_a_notice_suggests_is_one_layer_takes() {
    let folder = "a".repeat(100);
    for names in [
        vec![format!("{folder}/dem.tif")],
        vec!["b/slope.tif".to_string(), format!("{folder}/dem.tif")],
        vec![format!("{folder}/dem.tif"), "dem.tif".to_string()],
    ] {
        let members: Vec<(&str, Vec<u8>)> = names.iter().map(|n| (n.as_str(), tiff(1.0))).collect();
        let bytes = zip(&members);
        let e = read_zip_layers("t.zip", &bytes, &CsvOptions::default()).map(|_| ()).unwrap_err().to_string();
        let after = e.split_once("such as ").expect("a suggestion").1;
        let suggested = after.split("; ").next().unwrap_or(after);
        assert!(read_zip_geotiff("t.zip", &bytes, suggested).is_ok(), "{e}");
    }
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

const SAMPLE_GEOJSON: &[u8] =
    br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"id":1},"geometry":{"type":"Point","coordinates":[1.0,2.0]}}]}"#;

#[test]
fn non_geotiff_raster_members_with_geojson_are_reported_as_loss() {
    // GeoJSON + GrADS .ctl/.bin -> layer read and notice naming only .ctl.
    let with_ctl_bin = zip(&[("pts.geojson", SAMPLE_GEOJSON.to_vec()), ("t.ctl", b"DSET ^t.bin\n".to_vec()), ("t.bin", vec![0u8; 64])]);
    let layers = read_zip_layers("mixed_ctl.zip", &with_ctl_bin, &CsvOptions::default()).unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].dataset.name, "pts");
    let losses: Vec<_> = layers[0].report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).collect();
    assert_eq!(losses.len(), 1, "{:?}", layers[0].report.messages);
    assert!(losses[0].text.contains("1 raster member not added (t.ctl): unzip it and add it by itself"), "{}", losses[0].text);
    assert!(layers[0].report.messages.iter().all(|n| !n.text.contains("t.bin")), "{:?}", layers[0].report.messages);

    // GeoJSON + GrADS .ctl/.dat and .hdr sidecar -> .dat isn't inflated as a table, and is named with .ctl in the notice.
    let with_ctl_dat = zip(&[
        ("pts.geojson", SAMPLE_GEOJSON.to_vec()),
        ("t.ctl", b"DSET ^t.dat\n".to_vec()),
        ("t.dat", vec![0xff, 0xfe, 0x00, 0x01]),
        ("t.hdr", b"nrows 4\n".to_vec()),
    ]);
    let layers = read_zip_layers("mixed_dat.zip", &with_ctl_dat, &CsvOptions::default()).unwrap();
    assert_eq!(layers[0].report.messages.len(), 1, "{:?}", layers[0].report.messages);
    assert!(
        layers[0].report.messages[0].text.contains("1 raster member not added (t.ctl (with t.dat)): unzip it and add it by itself"),
        "{}",
        layers[0].report.messages[0].text
    );
    assert_eq!(layers[0].report.messages[0].loss, Some(LossCode::DroppedFeature));

    // GeoJSON + SRTM .hgt -> notice naming .hgt, never inflated (even if central directory size lies).
    let with_hgt = damaged(zip(&[("pts.geojson", SAMPLE_GEOJSON.to_vec()), ("S21W044.hgt", vec![0u8; 8 << 20])]), "S21W044.hgt");
    let layers = read_zip_layers("mixed_hgt.zip", &with_hgt, &CsvOptions::default()).unwrap();
    let note = layers[0].report.messages.iter().find(|n| n.loss == Some(LossCode::DroppedFeature)).unwrap();
    assert!(note.text.contains("1 raster member not added (S21W044.hgt): unzip it and add it by itself"), "{}", note.text);

    // GeoJSON + both GeoTIFF and another raster -> one DroppedFeature notice naming both.
    let with_both = zip(&[
        ("pts.geojson", SAMPLE_GEOJSON.to_vec()),
        ("g.tif", tiff(1.0)),
        ("t.ctl", b"DSET ^t.bin\n".to_vec()),
        ("S21W044.hgt", vec![0u8; 8]),
    ]);
    let layers = read_zip_layers("mixed_both.zip", &with_both, &CsvOptions::default()).unwrap();
    let losses: Vec<_> = layers[0].report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).collect();
    assert_eq!(losses.len(), 1, "{:?}", layers[0].report.messages);
    assert!(
        losses[0].text.contains(r#"1 GeoTIFF member not added (g.tif): name one with "layer", such as g.tif"#)
            && losses[0].text.contains("2 raster members not added (S21W044.hgt, t.ctl): unzip them and add them by themselves"),
        "{}",
        losses[0].text
    );

    // GeoJSON only (and plain images / macOS resource forks) -> no notice.
    let clean = zip(&[
        ("pts.geojson", SAMPLE_GEOJSON.to_vec()),
        ("photo.png", vec![0u8; 8]),
        ("thumb.jpg", vec![0u8; 8]),
        ("__MACOSX/._S21W044.hgt", vec![0u8; 8]),
    ]);
    let layers = read_zip_layers("clean.zip", &clean, &CsvOptions::default()).unwrap();
    assert!(layers[0].report.messages.is_empty(), "{:?}", layers[0].report.messages);
}

#[test]
fn a_zip_with_only_an_asc_errors_naming_it() {
    let bytes = zip(&[("grid.asc", b"ncols 2\nnrows 2\n".to_vec())]);
    let e = read_zip_layers("only_asc.zip", &bytes, &CsvOptions::default()).map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("1 raster member not added (grid.asc): unzip it and add it by itself"), "{e}");
    assert!(!e.contains("rename delimited text to .txt"), "{e}");
}

#[test]
fn seven_raster_members_name_five_and_count_the_rest() {
    let bytes = zip(&[
        ("pts.geojson", SAMPLE_GEOJSON.to_vec()),
        ("r1.asc", vec![0]),
        ("r2.ctl", vec![0]),
        ("r3.dt0", vec![0]),
        ("r4.dt1", vec![0]),
        ("r5.dt2", vec![0]),
        ("r6.grb2", vec![0]),
        ("r7.hgt", vec![0]),
    ]);
    let layers = read_zip_layers("many.zip", &bytes, &CsvOptions::default()).unwrap();
    let note = layers[0].report.messages.iter().find(|n| n.loss == Some(LossCode::DroppedFeature)).unwrap();
    assert!(
        note.text.contains(
            "7 raster members not added (r1.asc, r2.ctl, r3.dt0, r4.dt1, r5.dt2, and 2 more): unzip them and add them by themselves"
        ),
        "{}",
        note.text
    );
    assert!(!note.text.contains("r6.grb2") && !note.text.contains("r7.hgt"), "{}", note.text);
}

#[test]
fn long_path_ctl_and_dat_keep_their_filenames_in_the_notice() {
    let dir = "nested_folder_".repeat(8);
    let ctl = format!("{dir}/t.ctl");
    let dat = format!("{dir}/t.dat");
    assert!(ctl.chars().count() > 80);
    let bytes = zip(&[
        ("pts.geojson", SAMPLE_GEOJSON.to_vec()),
        (ctl.as_str(), b"DSET ^t.dat\n".to_vec()),
        (dat.as_str(), vec![0xff, 0xfe, 0x00, 0x01]),
    ]);
    let layers = read_zip_layers("long_ctl_dat.zip", &bytes, &CsvOptions::default()).unwrap();
    let note = layers[0].report.messages.iter().find(|n| n.loss == Some(LossCode::DroppedFeature)).unwrap();
    assert!(note.text.contains("…") && note.text.contains("/t.ctl (with ") && note.text.contains("/t.dat)"), "{}", note.text);
    assert!(!note.text.contains(&ctl) && !note.text.contains(&dat), "{}", note.text);
}
