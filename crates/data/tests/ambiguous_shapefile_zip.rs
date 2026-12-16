//! Refuse ambiguous Shapefile matches before archive order can assign the wrong attributes (#4550).

use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, io, zip};

fn parts(stem: &str, x: f64, site: &str) -> Vec<(String, Vec<u8>)> {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("site", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(x, 24.0))), vec![Value::Text(site.into())]);
    let (parts, lost) = io::shapefile_parts(&ds).unwrap();
    assert_eq!(lost, 0);
    parts.into_iter().map(|(ext, bytes)| (format!("{stem}.{ext}"), bytes)).collect()
}

fn pair(names: [&str; 2], reverse_dbf: bool) -> Vec<(String, Vec<u8>)> {
    let mut entries = parts(names[0], 120.0, "A");
    entries.extend(parts(names[1], 121.0, "B"));
    if reverse_dbf {
        let at: Vec<_> = entries.iter().enumerate().filter_map(|(i, (n, _))| n.ends_with(".dbf").then_some(i)).collect();
        entries.swap(at[0], at[1]);
    }
    entries
}

fn sites(layers: &[(Dataset, rustgis_data::ReadReport)]) -> Vec<(i64, String)> {
    let mut sites: Vec<_> = layers.iter().map(|(d, _)| (d.extent().center().x as i64, d.value(0, 0).to_string())).collect();
    sites.sort();
    sites
}

/// Replace equal-length ASCII placeholders in both directory and local names with the two
/// CP950 names from #4550. Neither name is UTF-8; both decode to two replacement characters.
/// Payloads and their CRCs are untouched, and the UTF-8 name flag is cleared in both headers.
fn legacy_names(mut bytes: Vec<u8>) -> Vec<u8> {
    let word = |b: &[u8], at| u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) as usize;
    let long = |b: &[u8], at| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    let end = bytes.len() - 22;
    assert_eq!(&bytes[end..end + 4], b"PK\x05\x06");
    let mut at = long(&bytes, end + 16);
    for _ in 0..word(&bytes, end + 10) {
        assert_eq!(&bytes[at..at + 4], b"PK\x01\x02");
        let local = long(&bytes, at + 42);
        assert_eq!(&bytes[local..local + 4], b"PK\x03\x04");
        let raw = match &bytes[at + 46..at + 48] {
            b"aa" => [0xa4, 0xf4],
            b"bb" => [0xbe, 0xf4],
            other => panic!("unexpected placeholder: {other:?}"),
        };
        for (name, flags) in [(at + 46, at + 8), (local + 30, local + 6)] {
            bytes[name..name + 2].copy_from_slice(&raw);
            let flag = (word(&bytes, flags) as u16) & !(1 << 11);
            bytes[flags..flags + 2].copy_from_slice(&flag.to_le_bytes());
        }
        at += 46 + word(&bytes, at + 28) + word(&bytes, at + 30) + word(&bytes, at + 32);
    }
    bytes
}

#[test]
fn lossy_zip_names_cannot_swap_shapefile_attributes() {
    for reverse in [true, false] {
        let bytes = legacy_names(zip::write(&pair(["aa", "bb"], reverse)).unwrap());
        match io::read_zip("legacy.zip", &bytes) {
            Ok(layers) => panic!("ambiguous archive accepted (reversed DBFs: {reverse}): {:?}", sites(&layers)),
            Err(e) => {
                let e = e.to_string();
                assert!(e.contains("legacy.zip") && e.contains("ambiguous Shapefile"), "{e}");
                assert!(e.contains("rename"), "{e}");
            }
        }
    }
}

#[test]
fn competing_shapefile_members_are_refused_before_any_layer_is_read() {
    for ext in ["shp", "dbf", "shx", "prj", "cpg"] {
        for reverse in [false, true] {
            let mut entries = parts("places", 120.0, "A");
            let bytes = entries.iter().find(|(n, _)| n.ends_with(&format!(".{ext}"))).unwrap().1.clone();
            entries.push((format!("PLACES.{}", ext.to_ascii_uppercase()), bytes));
            entries.push(("valid.csv".into(), b"name,value\nclean,1\n".to_vec()));
            if reverse {
                entries.reverse();
            }
            let error =
                io::read_zip("competing.zip", &zip::write(&entries).unwrap()).err().unwrap_or_else(|| panic!("ambiguous .{ext} accepted"));
            let error = error.to_string();
            assert!(error.contains("ambiguous Shapefile") && error.contains(&format!(".{ext}")), "{error}");
        }
    }
}

#[test]
fn distinct_utf8_names_and_separate_directories_keep_their_own_attributes() {
    for names in [["水", "橋"], ["one/places", "two/places"]] {
        for reverse in [true, false] {
            let layers = io::read_zip("clean.zip", &zip::write(&pair(names, reverse)).unwrap()).unwrap();
            assert_eq!(sites(&layers), [(120, "A".into()), (121, "B".into())]);
            assert!(layers.iter().all(|(_, r)| r.messages.is_empty()), "{layers:?}");
        }
    }
}

#[test]
fn explicit_overrides_ignore_only_the_companions_they_replace() {
    let mut entries = parts("places", 120.0, "A");
    entries.extend([("PLACES.PRJ".into(), vec![0]), ("PLACES.CPG".into(), vec![0])]);
    entries.reverse();
    let bytes = zip::write(&entries).unwrap();
    let options = io::CsvOptions { crs: Some(rustgis_data::raster::Crs::LonLat), ..Default::default() };
    for (options, encoding) in [(&options, None), (&io::CsvOptions::default(), Some("UTF-8"))] {
        let error = io::read_zip_layers_with_encoding("override.zip", &bytes, options, encoding).err().unwrap().to_string();
        assert!(error.contains("ambiguous Shapefile"), "{error}");
    }
    let layers = io::read_zip_layers_with_encoding("override.zip", &bytes, &options, Some("UTF-8")).unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].dataset.value(0, 0), &Value::Text("A".into()));
}

#[test]
fn gathered_competing_companions_are_also_refused() {
    let mut files = parts("places", 120.0, "A");
    let shx = files.iter().find(|(n, _)| n.ends_with(".shx")).unwrap().1.clone();
    files.push(("places.SHX".into(), shx));
    let (gathered, problems) = io::gather_shapefiles(files);
    assert!(problems.is_empty());
    assert_eq!(gathered.len(), 1);
    let (name, bytes) = &gathered[0];
    let error = io::read_zip(name, bytes).unwrap_err().to_string();
    assert!(error.contains("ambiguous Shapefile") && error.contains(".shx"), "{error}");
}

#[test]
fn ambiguity_error_bounds_and_cleans_both_member_names() {
    let stem = format!("p\x1b[2J\n{}", "橋".repeat(100));
    let mut entries = parts(&stem, 120.0, "A");
    entries.push((format!("{}.DBF", stem.to_ascii_uppercase()), vec![]));
    let error = io::read_zip("names.zip", &zip::write(&entries).unwrap()).unwrap_err().to_string();
    assert!(!error.chars().any(char::is_control));
    for prefix in ["p[2J", "P[2J"] {
        assert!(error.contains(&format!("'{prefix}{}…'", "橋".repeat(76))));
    }
    assert!(error.contains(".dbf") && error.contains("rename"));
}
