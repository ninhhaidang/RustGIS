//! `info.fileLayers` of an ArcGIS package run by the Assistant: unpacked and listed on a read
//! thread, not on the thread that runs the command (#4650). The relay's route, an attached agent's,
//! is tested with its other reads (`relay/archive_tests.rs`), on these fixtures.

use std::path::Path;

use rustgis_engine::analysis::control::Control;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

use crate::agent::{Agent, Entry, Step};

/// One point, the layer the package holds.
const TOWNS: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10,45]}}]}"#;

/// A session whose packages are unpacked under `dir`, and a layer package in `dir` holding one
/// GeoJSON layer, `p30/towns.geojson`.
pub(crate) fn package(dir: &Path) -> (Session, String) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
    let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    let pkinfo = "<pkinfo><name>Towns</name><version>3.1</version><type>Layer Package</type></pkinfo>";
    for (name, text) in [("esriinfo/item.pkinfo", pkinfo), ("p30/towns.geojson", TOWNS)] {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
    }
    let path = dir.join("Towns.lpkx");
    std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
    let mut s = Session::new(Project::default());
    s.set_packages_folder(Some(dir.join("Packages")));
    (s, path.display().to_string())
}

/// A GeoJSON file in `dir`, which isn't a package.
pub(crate) fn plain_file(dir: &Path) -> String {
    let path = dir.join("plain.geojson");
    std::fs::write(&path, TOWNS).unwrap();
    path.display().to_string()
}

/// Whether the package's layer was unpacked for a session made by [`package`] in `dir`.
pub(crate) fn unpacked(dir: &Path) -> bool {
    fn under(folder: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else { return false };
        entries.flatten().any(|e| e.file_name() == "towns.geojson" || under(&e.path()))
    }
    under(&dir.join("Packages"))
}

/// The folder a package made by [`package`] in `dir` is unpacked to.
pub(crate) fn towns_folder(dir: &Path) -> String {
    dir.join("Packages").join("Towns").display().to_string()
}

/// The Assistant's `run_command` results that didn't fail, in order.
fn listings(a: &Agent) -> Vec<Value> {
    a.transcript
        .iter()
        .filter_map(|entry| match entry {
            Entry::Tool { name, result, error: false, .. } if name == "run_command" => serde_json::from_str(result).ok(),
            _ => None,
        })
        .collect()
}

/// Approved, the Assistant's listing of a package waits for its read (`Step::Read`): nothing is
/// unpacked before the read runs, and the listing lands with the package's layer. A file that
/// isn't a package is listed as the command runs, as before.
#[test]
fn the_assistant_lists_a_package_on_a_read_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, path) = package(dir.path());
    let mark = s.notice_mark();
    let mut a = Agent::new(super::cfg("openai"), &s);
    let Step::Send(_) = a.ask("list the layers in the package", &s) else { panic!("expected a request") };
    let args = json!({"command": "info.fileLayers", "params": {"path": path}});
    assert_eq!(a.receive(a.generation(), super::ok(super::call("fl1", "run_command", args)), &mut s), Step::Confirm);
    assert_eq!(super::answer(&mut a, true, false, &mut s), Step::Read, "the package must be listed on a read thread");
    assert!(!unpacked(dir.path()), "unpacked on the calling thread");
    let done = a.take_read().expect("the listing's read").run(&Control::stoppable());
    assert!(unpacked(dir.path()));
    let Step::Send(_) = a.finish_read(a.generation(), done, &mut s) else { panic!("expected a request") };
    let listed = listings(&a);
    assert_eq!(listed.len(), 1, "{:?}", a.transcript);
    assert_eq!(listed[0], json!({"count": 1, "folder": towns_folder(dir.path()), "layers": ["p30/towns.geojson"]}));

    let args = json!({"command": "info.fileLayers", "params": {"path": plain_file(dir.path())}});
    assert_eq!(a.receive(a.generation(), super::ok(super::call("fl2", "run_command", args)), &mut s), Step::Confirm);
    assert!(matches!(super::answer(&mut a, true, false, &mut s), Step::Send(_)), "a plain file is listed at once");
    let listed = listings(&a);
    assert_eq!(listed.len(), 2, "{:?}", a.transcript);
    assert_eq!(listed[1], json!({"count": 1, "layers": ["plain"]}));
    // Clean files: no warning, no loss, nothing said.
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
}
