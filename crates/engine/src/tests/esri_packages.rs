//! ArcGIS Pro and ArcMap packages, recognised by name and refused with how to get at their data
//! (#4159), wherever a file is opened: Add Data by path or by its bytes, and Open Project.
use super::*;

/// Each package's extension and the words its refusal names it with.
const PACKAGES: &[(&str, &str)] = &[
    ("ppkx", "an ArcGIS Pro project package (a 7z archive)"),
    ("mpkx", "an ArcGIS Pro map package (a 7z archive)"),
    ("lpkx", "an ArcGIS Pro layer package (a 7z archive)"),
    ("mpk", "an ArcMap map package (an archive that 7-Zip opens)"),
    ("lpk", "an ArcMap layer package (an archive that 7-Zip opens)"),
];

/// The start of a 7z archive, as an ArcGIS Pro package begins.
const SEVEN_ZIP: &[u8] = b"7z\xBC\xAF\x27\x1C\x00\x04";

const HOW: &str = ": unpack it, with 7-Zip for one, and add the data inside, such as its .gdb folder";

#[test]
fn esri_packages_are_refused_by_name_with_how_to_get_at_their_data() {
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-esri-packages-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut s = Session::new(sample::world_project());
    let layers = s.map().layers.len();
    let (opened, undo) = (s.path.clone(), s.can_undo());
    for (ext, what) in PACKAGES {
        // Upper case too, as Windows names them.
        for name in [format!("Chile.{ext}"), format!("Chile.{}", ext.to_ascii_uppercase())] {
            let path = dir.0.join(&name);
            std::fs::write(&path, SEVEN_ZIP).unwrap();
            let path = path.display().to_string();
            let refusal = format!("[error.unsupported-package] {path}: unsupported file type: {what}{HOW}");
            assert_eq!(s.run("layer.addData", &json!({"path": path})).unwrap_err(), refusal);
            assert_eq!(s.run("project.open", &json!({"path": path})).unwrap_err(), refusal);
            // The browser's upload, refused before its bytes are decoded.
            let bytes = json!({"fileName": name, "data": "N3q8ryccAAQ="});
            assert_eq!(
                s.run("layer.addDataBytes", &bytes).unwrap_err(),
                format!("[error.unsupported-package] {name}: unsupported file type: {what}{HOW}")
            );
        }
    }
    // Nothing was added, and the project is the one that was open.
    assert_eq!(s.map().layers.len(), layers);
    assert_eq!((s.path.clone(), s.can_undo()), (opened, undo));
}

/// A package by its address is refused by the address's file name, its query and fragment left
/// out, before anything is asked of the server: on the command line, in the app (no request left
/// for it to fetch), and a download that landed all the same, whose bytes are let go.
#[test]
fn esri_packages_by_address_are_refused_before_anything_is_fetched() {
    let (base, asked) = serve_files(vec![("/d/Chile.ppkx?token=1".into(), SEVEN_ZIP.to_vec())]);
    let mut s = Session::new(Project::default());
    for (ext, what) in PACKAGES {
        for url in [format!("{base}/d/Chile.{ext}?token=1"), format!("{base}/d/Chile.{}#x", ext.to_ascii_uppercase())] {
            let error = s.run("layer.addUrl", &json!({"url": url})).unwrap_err();
            assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::UnsupportedPackage));
            assert!(error.ends_with(&format!(": unsupported file type: {what}{HOW}")) && error.contains("Chile."), "{error}");
        }
    }
    assert!(asked.lock().unwrap().is_empty(), "{:?}", asked.lock().unwrap());
    // The app's route leaves no request to fetch.
    s.leave_downloads = true;
    assert!(s.run("layer.addUrl", &json!({"url": format!("{base}/d/Chile.ppkx?token=1")})).is_err());
    assert!(s.url_requests.is_empty());
    // A package downloaded all the same is refused by its address, and its bytes aren't kept.
    let id = s.download_started();
    assert!(s.download_landed(id, SEVEN_ZIP.to_vec()));
    let error = s.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/Chile.lpk?k=1"})).unwrap_err();
    assert!(error.ends_with(&format!(": unsupported file type: an ArcMap layer package (an archive that 7-Zip opens){HOW}")), "{error}");
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::UnsupportedPackage));
    assert!(s.downloaded.is_empty());
    assert!(s.map().layers.is_empty());
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn package_code_keeps_valid_uploads_and_other_read_failures_separate() {
    use rustgis_data::error::ErrorCode;
    let mut s = Session::new(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "accepted.csv", "text": "lon,lat\n1,2\n"})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    for (name, text) in [("bad.geojson", "not JSON"), ("unknown.bin", "not a vector file")] {
        let error = s.run("layer.addDataText", &json!({"fileName": name, "text": text})).unwrap_err();
        assert_ne!(ErrorCode::from_message(&error), Some(ErrorCode::UnsupportedPackage), "{error}");
    }
    // The broad typed variant also represents unsupported operations and CRS, and stays plain.
    let unrelated = rustgis_data::DataError::Unsupported("operation or CRS".into());
    assert_eq!(unrelated.code(), None);
    assert_eq!(unrelated.to_string(), "unsupported file type: operation or CRS");
}
