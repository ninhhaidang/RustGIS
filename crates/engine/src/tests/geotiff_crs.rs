//! A GeoTIFF whose own coordinate system can't place it (none, or a `LOCAL_CS`) opens with the
//! `"crs"` given or as a scan, and is refused with the ways out otherwise (#4500).
use super::*;
use rustgis_data::raster::Crs;

/// A 2 × 2 byte TIFF placed as the issue's files are (0.64 m cells from 23500 / 269500), with no
/// coordinate system, the GeoKeys and citation GDAL writes for `LOCAL_CS["Drawing", …]`, or
/// EPSG:31255, written by hand as the engine has no TIFF writer of its own for such keys.
fn tiff(system: System) -> Vec<u8> {
    // (tag, type, count, value bytes): 3 SHORT, 4 LONG, 2 ASCII, 12 DOUBLE.
    let short = |v: &[u16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let double = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (256, 3, 1, short(&[2])),
        (257, 3, 1, short(&[2])),
        (258, 3, 1, short(&[8])),
        (259, 3, 1, short(&[1])),
        (262, 3, 1, short(&[1])),
        (273, 4, 1, vec![0; 4]),
        (277, 3, 1, short(&[1])),
        (278, 3, 1, short(&[2])),
        (279, 4, 1, 4u32.to_le_bytes().to_vec()),
        (33550, 12, 3, double(&[0.64, 0.64, 0.0])),
        (33922, 12, 6, double(&[0.0, 0.0, 0.0, 23_500.0, 269_500.0, 0.0])),
    ];
    match system {
        // No GeoTIFF tags at all: not even a transform.
        System::Untagged => entries.retain(|(tag, ..)| *tag < 33550),
        System::None => {}
        System::Local => {
            let keys = [1, 1, 0, 3, 1025, 0, 1, 1, 1026, 34737, 8, 0, 3076, 0, 1, 9001];
            entries.push((34735, 3, keys.len() as u32, short(&keys)));
            entries.push((34737, 2, 9, b"Drawing|\0".to_vec()));
        }
        System::Mgi => {
            let keys = [1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 31255];
            entries.push((34735, 3, keys.len() as u32, short(&keys)));
        }
    }
    // Header, then the IFD, then the values too large to sit in it, then the pixels.
    let ifd_len = 2 + entries.len() * 12 + 4;
    let mut extra = Vec::new();
    let mut ifd = (entries.len() as u16).to_le_bytes().to_vec();
    let extra_at = 8 + ifd_len;
    let pixels_at = |extra: &Vec<u8>| (extra_at + extra.len()) as u32;
    let mut strip_slot = None;
    for (tag, kind, count, value) in &entries {
        ifd.extend(tag.to_le_bytes());
        ifd.extend(kind.to_le_bytes());
        ifd.extend(count.to_le_bytes());
        if *tag == 273 {
            strip_slot = Some(ifd.len());
            ifd.extend([0; 4]);
        } else if value.len() <= 4 {
            let mut v = value.clone();
            v.resize(4, 0);
            ifd.extend(v);
        } else {
            ifd.extend(((extra_at + extra.len()) as u32).to_le_bytes());
            extra.extend(value);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
        }
    }
    ifd.extend([0; 4]);
    let at = pixels_at(&extra).to_le_bytes();
    if let Some(slot) = strip_slot {
        ifd[slot..slot + 4].copy_from_slice(&at);
    }
    let mut out = b"II*\0".to_vec();
    out.extend(8u32.to_le_bytes());
    out.extend(ifd);
    out.extend(extra);
    out.extend([1u8, 2, 3, 4]);
    out
}

#[derive(Clone, Copy)]
enum System {
    Untagged,
    None,
    Local,
    Mgi,
}

/// A TIFF written to a file of its own, removed however the test ends.
struct TiffFile(std::path::PathBuf);

impl TiffFile {
    fn new(tag: &str, system: System) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-4500-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{tag}.tif"));
        std::fs::write(&path, tiff(system)).unwrap();
        TiffFile(path)
    }
}

impl Drop for TiffFile {
    fn drop(&mut self) {
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn shown(s: &Session) -> &rustgis_data::raster::Raster {
    s.map().layers.last().unwrap().raster.as_ref().unwrap().data.as_ref().unwrap()
}

/// Without `"crs"` or `"as": "scan"`, each file is refused with what is wrong and both ways out.
#[test]
fn a_tiff_whose_system_cant_place_it_is_refused_with_the_ways_out() {
    for (system, tag, what) in [
        (System::None, "nocrs", "it has a georeference but no coordinate system"),
        (System::Local, "local", "it names a local coordinate system (LOCAL_CS \"Drawing\") that can't be placed on the map"),
    ] {
        let file = TiffFile::new(tag, system);
        let mut s = Session::new(Project::default());
        let error = s.run("layer.addData", &json!({"path": file.0})).unwrap_err();
        assert!(
            error.ends_with(&format!("{tag}.tif: {what}: give \"crs\" (such as EPSG:32633) or open it with \"as\": \"scan\"")),
            "{error}"
        );
        assert!(s.map().layers.is_empty());
    }
}

/// The `"crs"` given places a file with no system, or a local one, says so once with no loss code,
/// is kept with the layer, and places it again when the project reopens.
#[test]
fn the_crs_given_places_a_tiff_without_a_usable_system_and_reopens() {
    let mgi = Crs::parse("EPSG:31255").unwrap();
    for (system, tag) in [(System::None, "nocrs"), (System::Local, "local")] {
        let file = TiffFile::new(tag, system);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:31255"})).unwrap();
        let r = shown(&s);
        assert_eq!((r.crs, r.transform.origin_x, r.transform.origin_y, r.crs_assumed), (mgi, 23_500.0, 269_500.0, false));
        let e = r.extent();
        assert!((13.6448..13.6455).contains(&e.min_x) && (47.5634..47.5639).contains(&e.max_y), "{e:?}");
        let given: Vec<_> = s.notices.iter().filter(|n| n.text.contains("read in EPSG:31255, the coordinate system given")).collect();
        assert_eq!(given.len(), 1, "{:?}", s.notices);
        assert_eq!(given[0].loss(), None);
        // Kept with the layer, and needing a reader that takes it.
        let saved = serde_json::to_value(&s.project).unwrap();
        assert!(saved["requires"].as_array().unwrap().contains(&json!("geotiff-crs")), "{saved}");
        let mut restored: Project = serde_json::from_value(saved).unwrap();
        restored.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap().reload().unwrap();
        let s = Session::new(restored);
        assert_eq!(shown(&s).crs, mgi);
    }
}

/// A file naming its own usable system is read in it: a different system given is said to be set
/// aside, and nothing is said without one.
#[test]
fn a_tiff_naming_its_own_system_keeps_it_and_says_the_given_one_is_set_aside() {
    let file = TiffFile::new("mgi", System::Mgi);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:3857"})).unwrap();
    assert_eq!(shown(&s).crs, Crs::parse("EPSG:31255").unwrap());
    let aside: Vec<_> = s.notices.iter().filter(|n| n.text.contains("set aside")).collect();
    assert_eq!(aside.len(), 1, "{:?}", s.notices);
    assert!(aside[0].text.contains("the \"crs\" given (EPSG:3857) is set aside: the file names its own coordinate system, EPSG:31255"));
    assert_eq!(aside[0].loss(), None);
    // The system set aside isn't kept: the project reopens in the file's own and needs no reader
    // that takes it, and a file put in its place later that names none is refused, not placed by it.
    assert_eq!(s.map().layers.last().unwrap().raster.as_ref().unwrap().crs, None);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("geotiff-crs"))), "{saved}");
    let mut restored: Project = serde_json::from_value(saved).unwrap();
    restored.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap().reload().unwrap();
    assert_eq!(shown(&Session::new(restored.clone())).crs, Crs::parse("EPSG:31255").unwrap());
    std::fs::write(&file.0, tiff(System::None)).unwrap();
    let error = restored.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap().reload().unwrap_err().to_string();
    assert!(error.contains("no coordinate system"), "{error}");

    let mut s = Session::new(Project::default());
    std::fs::write(&file.0, tiff(System::Mgi)).unwrap();
    s.run("layer.addData", &json!({"path": file.0})).unwrap();
    assert_eq!(shown(&s).crs, Crs::parse("EPSG:31255").unwrap());
    assert!(!s.notices.iter().any(|n| n.text.contains("crs")), "{:?}", s.notices);
}

/// `"as": "scan"` opens any of them as a picture without coordinates, its pixels as stored; a
/// `"crs"` given with it is said to be ignored, and isn't kept.
#[test]
fn a_tiff_opens_as_a_scan_whatever_its_tags_say() {
    for (system, tag) in [(System::None, "nocrs"), (System::Local, "local"), (System::Mgi, "mgi")] {
        let file = TiffFile::new(tag, system);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": file.0, "as": "scan", "crs": "EPSG:31255"})).unwrap();
        let r = shown(&s);
        assert_eq!((r.width, r.height, r.georeferenced), (2, 2, false), "{tag}");
        assert_eq!(r.bands[0].data, [1.0, 2.0, 3.0, 4.0]);
        assert!(s.notices.iter().any(|n| n.text.contains("the \"crs\" given is ignored: a picture opened as a scan")), "{:?}", s.notices);
        assert_eq!(s.map().layers.last().unwrap().raster.as_ref().unwrap().crs, None);
    }
}

/// An upload's bytes are read alike: as a scan, and with the system given.
#[test]
fn an_uploaded_tiff_takes_the_crs_given_or_opens_as_a_scan() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(tiff(System::Local));
    let mut s = Session::new(Project::default());
    assert!(s.run("layer.addDataBytes", &json!({"fileName": "local.tif", "data": data})).unwrap_err().contains("LOCAL_CS \"Drawing\""));
    s.run("layer.addDataBytes", &json!({"fileName": "local.tif", "data": data, "crs": "EPSG:31255"})).unwrap();
    assert_eq!(shown(&s).crs, Crs::parse("EPSG:31255").unwrap());
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "local.tif", "data": data, "as": "scan"})).unwrap();
    assert!(!shown(&s).georeferenced);
}

/// Original Image Grid of a file placed by the `"crs"` given is its grid in that system, from a
/// local file and from an upload's copy alike (#4500).
#[test]
fn the_original_grid_of_a_tiff_placed_by_the_crs_given_is_in_it() {
    use base64::Engine;
    let file = TiffFile::new("grid", System::Local);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:31255"})).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(tiff(System::Local));
    let mut uploaded = Session::new(Project::default());
    uploaded.run("layer.addDataBytes", &json!({"fileName": "local.tif", "data": data, "crs": "EPSG:31255"})).unwrap();
    for s in [&s, &uploaded] {
        let layer = s.map().layers.last().unwrap().raster.as_ref().unwrap();
        let frame = crate::image_grid::read(layer).unwrap();
        assert_eq!((frame.epsg, frame.width, frame.height), (31255, 2, 2));
        assert_eq!(frame.affine, [23_500.0, 0.64, 0.0, 269_500.0, 0.0, -0.64]);
    }
}

/// A geographic GeoTIFF with no EPSG code is placed by the `"crs"` given the same way whether it is
/// large enough to try the in-place reader or not: that reader's header would assume WGS 84, which
/// it doesn't take, so the file is read whole in the system given, and nothing is said set aside.
#[test]
fn a_geographic_tiff_without_a_code_is_placed_alike_in_place_or_whole() {
    use rustgis_data::raster::cog::{Example, example_with};
    let dir = std::env::temp_dir().join(format!("rustgis-4500-geographic-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("geographic.tif");
    std::fs::write(&path, example_with(&Example { size: 64, tile: 32, no_epsg: true, ..Example::default() })).unwrap();
    let etrs89 = Crs::parse("EPSG:4258").unwrap();
    for in_place in [true, false] {
        // Large enough to try the in-place reader, or not.
        let _held = in_place.then(|| super::tiled_files::HeldWhole::at(16));
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path, "crs": "EPSG:4258"})).unwrap();
        let layer = s.map().layers.last().unwrap().raster.as_ref().unwrap();
        assert!(!layer.tiled, "in place: {in_place}");
        let r = shown(&s);
        assert_eq!((r.crs, r.crs_given, r.crs_assumed), (etrs89, true, false), "in place: {in_place}");
        assert!(!s.notices.iter().any(|n| n.text.contains("set aside")), "{:?}", s.notices);
        assert_eq!(layer.crs.as_deref(), Some("EPSG:4258"));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `"crs"` given for a TIFF with no GeoTIFF tags has nothing to place: it opens as a scan, and a
/// notice says the system given is ignored and why, by path and upload alike (#4500).
#[test]
fn a_crs_given_for_a_tiff_without_geotiff_tags_is_said_ignored() {
    use base64::Engine;
    let file = TiffFile::new("untagged", System::Untagged);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:31255"})).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(tiff(System::Untagged));
    let mut uploaded = Session::new(Project::default());
    uploaded.run("layer.addDataBytes", &json!({"fileName": "untagged.tif", "data": data, "crs": "EPSG:31255"})).unwrap();
    for s in [&s, &uploaded] {
        assert!(!shown(s).georeferenced);
        let said: Vec<_> =
            s.notices.iter().filter(|n| n.text.contains("the \"crs\" given is ignored: the TIFF has no GeoTIFF tags")).collect();
        assert_eq!(said.len(), 1, "{:?}", s.notices);
        assert_eq!(said[0].loss(), None);
        assert_eq!(s.map().layers.last().unwrap().raster.as_ref().unwrap().crs, None);
    }
    // Without "crs", nothing of the kind is said.
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text.contains("\"crs\"")), "{:?}", s.notices);
}

/// A layer placed by the `"crs"` given keeps it only while it places the file: once the file is
/// replaced by one naming its own system, a reload or a repair reads that and drops the request,
/// so the project doesn't save a system its file sets aside (#4500).
#[test]
fn a_reload_of_a_file_that_now_names_its_system_drops_the_crs_given() {
    let file = TiffFile::new("replaced", System::None);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:32633"})).unwrap();
    assert_eq!(s.map().layers.last().unwrap().raster.as_ref().unwrap().crs.as_deref(), Some("EPSG:32633"));
    std::fs::write(&file.0, tiff(System::Mgi)).unwrap();
    let mgi = Crs::parse("EPSG:31255").unwrap();
    // A repair to the same file.
    let path = file.0.display().to_string();
    let repaired = s.map().layers.last().unwrap().raster.as_ref().unwrap().relinked(&path, None).unwrap();
    assert_eq!((repaired.data.as_ref().unwrap().crs, repaired.crs.as_deref()), (mgi, None));
    // Reload Data.
    let layer = s.project.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap();
    layer.reload().unwrap();
    assert_eq!((layer.data.as_ref().unwrap().crs, layer.crs.as_deref()), (mgi, None));
    assert!(layer.data.as_ref().unwrap().lost.iter().any(|n| n.text.contains("the \"crs\" given (EPSG:32633) is set aside")));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(!saved["requires"].as_array().is_some_and(|r| r.contains(&json!("geotiff-crs"))), "{saved}");
    // The file named none again: still placed by it while kept.
    let file = TiffFile::new("kept", System::Local);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:32633"})).unwrap();
    let layer = s.project.maps[0].layers.last_mut().unwrap().raster.as_mut().unwrap();
    layer.reload().unwrap();
    assert_eq!(layer.crs.as_deref(), Some("EPSG:32633"));
}

/// A `.prj` beside a TIFF the `"crs"` given places, naming another system, is set aside for the
/// one given, and said (plain), whether a world file is beside it or not; the same system says
/// nothing (#4500).
#[test]
fn a_prj_beside_a_tiff_placed_by_the_crs_given_is_said_set_aside() {
    let file = TiffFile::new("prj", System::None);
    let prj = file.0.with_extension("prj");
    let utm = r#"PROJCS["WGS 84 / UTM zone 33N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",15],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32633"]]"#;
    std::fs::write(&prj, utm).unwrap();
    for world in [false, true] {
        if world {
            std::fs::write(file.0.with_extension("tfw"), "0.64\n0\n0\n-0.64\n23500.32\n269499.68\n").unwrap();
        }
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:31255"})).unwrap();
        assert_eq!(shown(&s).crs, Crs::parse("EPSG:31255").unwrap(), "world file: {world}");
        let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("the .prj file's coordinate system")).collect();
        assert_eq!(said.len(), 1, "world file: {world}: {:?}", s.notices);
        assert!(said[0].text.contains("is set aside for the one given (EPSG:31255)"), "{}", said[0].text);
        assert_eq!(said[0].loss(), None);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:32633"})).unwrap();
        assert!(!s.notices.iter().any(|n| n.text.contains(".prj")), "{:?}", s.notices);
    }
    // One that can't be read is said not read, as for an ASCII grid; the system given is used.
    std::fs::write(&prj, "PROJCS[not a definition").unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": file.0, "crs": "EPSG:31255"})).unwrap();
    assert_eq!(shown(&s).crs, Crs::parse("EPSG:31255").unwrap());
    let said: Vec<_> = s
        .notices
        .iter()
        .filter(|n| n.text.contains("the .prj file isn't read: the coordinate system given (EPSG:31255) is used"))
        .collect();
    assert_eq!(said.len(), 1, "{:?}", s.notices);
    assert_eq!(said[0].loss(), None);
}

/// A `"crs"` given for a GeoTIFF read in place at a web address isn't applied, which is said, with
/// the download that takes it; without one nothing is said (#4500).
#[test]
fn a_crs_given_for_a_geotiff_read_in_place_by_address_is_said_not_applied() {
    let (base, _) = super::serve_ranges(rustgis_data::raster::cog::example(512, 128));
    let url = format!("{base}/scene.tif");
    let said = |p: Value| {
        let mut s = Session::new(Project::default());
        crate::cmd::layer::add_cog(&mut s, &p, &url, true).unwrap();
        s.notices
            .iter()
            .filter(|n| n.text.contains("the \"crs\" given isn't applied"))
            .map(|n| (n.text.clone(), n.loss()))
            .collect::<Vec<_>>()
    };
    let with = said(json!({"crs": "EPSG:31255"}));
    assert_eq!(with.len(), 1, "{with:?}");
    assert!(with[0].0.contains("add it with \"whole\": true") && with[0].1.is_none(), "{with:?}");
    assert!(said(json!({})).is_empty());
}

/// A `"crs"` given for a PNG (or JPEG, or PDF page) added as a picture isn't used: it is placed by a
/// world file and .prj, or not at all, and a notice says so; without one nothing is said.
#[test]
fn a_crs_given_for_a_png_is_said_ignored() {
    let file = TiffFile::new("picture", System::Untagged);
    let png = file.0.with_extension("png");
    let img = tiny_skia::Pixmap::new(4, 4).unwrap();
    img.save_png(&png).unwrap();
    for crs in [Some("EPSG:31255"), None] {
        let mut p = json!({"path": png});
        if let Some(c) = crs {
            p["crs"] = json!(c);
        }
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &p).unwrap();
        let said = s.notices.iter().filter(|n| n.text.contains("the \"crs\" given is ignored: a PNG, JPEG or PDF page")).count();
        assert_eq!(said, usize::from(crs.is_some()), "{:?}", s.notices);
    }
}
