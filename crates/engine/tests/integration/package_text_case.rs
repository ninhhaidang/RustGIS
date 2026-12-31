//! A text file inside an ArcGIS package is found by its path in any letter case (#4688).

use rustgis_engine::Session;
use rustgis_engine::project::Project;
use serde_json::json;

/// A folder of a test's own, removed after it.
struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-{name}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    dir
}

const PKINFO: &str = "<pkinfo><name>Stations</name><version>3.1</version><type>Layer Package</type></pkinfo>";
const TOWN: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;

/// A 7z archive of `files`, as ArcGIS writes a package.
fn package(files: &[(&str, &str)]) -> Vec<u8> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    for (name, text) in files {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn session(dir: &Dir) -> Session {
    let mut s = Session::new(Project::default());
    s.set_packages_folder(Some(dir.0.join("Packages")));
    s
}

fn names(s: &Session) -> Vec<&str> {
    s.map().layers.iter().map(|l| l.name.as_str()).collect()
}

/// A text file is named without regard to case, as a dataset is, and the layer keeps the path as
/// the package spells it (#4688).
#[test]
fn a_text_file_in_a_package_is_named_in_any_case() {
    let dir = dir("package-text-case");
    let path = dir.0.join("Stations.lpkx");
    let table = "id,name,x,y\n1,A,10,20\n2,B,11,21\n";
    let files = [
        ("esriinfo/item.pkinfo", PKINFO),
        ("p30/Sub/Stations.txt", table),
        ("p30/towns.geojson", TOWN),
        ("p30/\u{e1}guas.txt", table),
        ("p30/\u{e1}reas.geojson", TOWN),
    ];
    std::fs::write(&path, package(&files)).unwrap();
    let mut s = session(&dir);
    for asked in [json!({"layer": "P30/sub/stations.TXT"}), json!({"layers": ["p30/SUB/STATIONS.txt", "P30/Towns.geojson"]})] {
        let mut p = asked;
        p["path"] = json!(path.display().to_string());
        s.run("layer.addData", &p).unwrap();
    }
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("Stations")).count(), 2, "{:?}", names(&s));
    let saved = serde_json::to_string(&s.project).unwrap().replace("\\\\", "/");
    assert_eq!(saved.matches("Packages/Stations/p30/Sub/Stations.txt").count(), 2, "{saved}");
    // Its accent written after the letter, as macOS may.
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/A\u{301}guas.txt"})).unwrap();
    assert!(names(&s).contains(&"\u{e1}guas"), "{:?}", names(&s));
    // And a dataset's, found as one.
    let r = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "p30/A\u{301}reas.geojson"})).unwrap();
    assert!(names(&s).contains(&"\u{e1}reas"), "{:?} {r}", names(&s));
    let error = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "P30/sub"})).unwrap_err();
    assert!(error.contains("no layer 'P30/sub' in the package"), "{error}");
}

/// Of two folders whose names differ by case alone, one put there since it was unpacked, the one
/// spelled as asked is taken, each is looked in, and a name spelled as neither is refused, saying
/// both. Two hard links of one file are two names, and both are added.
#[cfg(target_os = "linux")]
#[test]
fn a_text_file_spelled_as_asked_is_taken_before_another_case() {
    let dir = dir("package-text-two-cases");
    let path = dir.0.join("Stations.lpkx");
    let table = "id,x,y\n1,1,20\n";
    std::fs::write(&path, package(&[("esriinfo/item.pkinfo", PKINFO), ("p30/A/only.txt", table), ("p30/A/both.txt", table)])).unwrap();
    let add = |asked: &str| {
        let mut s = session(&dir);
        s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": asked})).unwrap();
        serde_json::to_string(&s.project).unwrap()
    };
    assert!(add("p30/a/both.txt").contains("p30/A/both.txt"));
    let lower = dir.0.join("Packages/Stations/p30/a");
    std::fs::create_dir(&lower).unwrap();
    std::fs::write(lower.join("both.txt"), table).unwrap();
    for (asked, taken) in [("p30/a/both.txt", "p30/a/both.txt"), ("p30/A/both.txt", "p30/A/both.txt"), ("P30/a/only.txt", "p30/A/only.txt")]
    {
        assert!(add(asked).contains(taken), "{asked}");
    }
    let refused = session(&dir).run("layer.addData", &json!({"path": path.display().to_string(), "layer": "P30/A/Both.txt"})).unwrap_err();
    assert!(refused.contains("(p30/A/both.txt, p30/a/both.txt)"), "{refused}");
    let mut s = session(&dir);
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layers": ["p30/a/both.txt", "p30/A/both.txt"]})).unwrap();
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("both")).count(), 2, "{:?}", names(&s));
    std::fs::hard_link(dir.0.join("Packages/Stations/p30/A/only.txt"), lower.join("only.txt")).unwrap();
    let mut s = session(&dir);
    s.run("layer.addData", &json!({"path": path.display().to_string(), "layers": ["p30/A/only.txt", "p30/a/only.txt"]})).unwrap();
    assert_eq!(names(&s).iter().filter(|n| n.starts_with("only")).count(), 2, "{:?}", names(&s));
}
