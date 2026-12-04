//! A geotagged JPEG added as a scan (#3689) says its GPS position wasn't used to place it.

use super::layout_credits::Dir;
use super::*;
use base64::Engine as _;

/// The GPS notices since `mark`.
fn said(s: &Session, mark: u64) -> usize {
    s.notices_since(mark).iter().filter(|n| n.loss().is_some_and(|l| l.spec().id == "dropped.photo-position")).count()
}

#[test]
fn a_geotagged_jpeg_added_as_a_scan_says_so_also_when_the_project_is_reopened() {
    let dir = Dir::new("scan-gps");
    let photo = dir.0.join("geotagged.jpg");
    std::fs::write(&photo, rustgis_data::photo::example(true, (43.467_157, "N"), (11.885_126, "E"))).unwrap();
    let path = photo.display().to_string();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path, "as": "scan"})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));

    let project = dir.0.join("scan.rgis").display().to_string();
    s.run("project.save", &json!({"path": project})).unwrap();
    let mut again = Session::new(Project::default());
    let mark = again.notice_mark();
    again.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(said(&again, mark), 1, "{:?}", again.notices_since(mark));

    // Uploaded bytes say it too.
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&photo).unwrap());
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName": "geotagged.jpg", "data": data, "as": "scan"})).unwrap();
    assert_eq!(said(&s, mark), 1, "{:?}", s.notices_since(mark));

    // Added as a photo, its position is used: nothing to say.
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
}
