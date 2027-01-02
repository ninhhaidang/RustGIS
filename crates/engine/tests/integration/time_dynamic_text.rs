//! The map's time-window dynamic text follows both animation exporters and warns when unavailable.

#![cfg(not(target_arch = "wasm32"))]

use super::common::{credit_fixture::Dir, new_session};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

fn map_png(s: &mut Session, path: &std::path::Path) -> Vec<u8> {
    s.run("share.exportMap", &json!({"path": path, "width": 320, "height": 200, "dpi": 96})).unwrap();
    std::fs::read(path).unwrap()
}

#[test]
fn time_set_refuses_a_long_format_before_creating_or_changing_the_slider() {
    let mut s = new_session(Project::new("Time format limit"));
    let valid = format!("{}YYYY", "é".repeat(60));
    let invalid = json!({"start":"2020-01-01","end":"2023-01-01","show":"wide","format":format!("{valid}X")});
    let error = s.run("time.set", &invalid).unwrap_err();
    assert!(error.contains("date format takes at most 64 characters"), "{error}");
    assert!(s.map().time.is_none());

    let mark = s.notice_mark();
    s.run("time.set", &json!({"dates":["2008-07-01","2008-07-02"],"format":valid})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    let before = s.map().time.clone();
    assert_eq!(before.as_ref().unwrap().format, valid);
    let depth = s.undo_depth();
    let error = s.run("time.set", &invalid).unwrap_err();
    assert!(error.contains("date format takes at most 64 characters"), "{error}");
    assert_eq!(s.map().time, before);
    assert_eq!(s.undo_depth(), depth);
}

#[test]
fn time_and_camera_exports_draw_the_slider_window_on_each_frame() {
    let dir = Dir::new("time-dynamic-text");
    let mut s = new_session(Project::default());
    s.view_size = (640.0, 400.0);
    s.run("graphics.add", &json!({"shape": "text", "points": [[0, 0]], "text": "{timeStart}", "fontSize": 18})).unwrap();

    let off_path = dir.0.join("off.png");
    let mark = s.notice_mark();
    let off = map_png(&mut s, &off_path);
    assert!(
        s.notices_since(mark).iter().any(|notice| notice.text.contains("time slider is off")),
        "a map export says why the token stays as written"
    );

    s.run("animation.add", &Value::Null).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let animation_off = dir.0.join("animation-off.zip");
    s.run("animation.export", &json!({"path": animation_off, "fps": 1, "width": 320, "height": 200})).unwrap();
    let animation_off_frames = rustgis_data::zip::read(&std::fs::read(animation_off).unwrap()).unwrap();

    s.run("time.set", &json!({"dates": ["2008-07-01", "2008-07-02"], "date": "2008-07-01", "format": "MMMM DD, YYYY"})).unwrap();
    let on_path = dir.0.join("on.png");
    let mark = s.notice_mark();
    let on = map_png(&mut s, &on_path);
    assert_ne!(off, on, "the enabled slider fills the map text");
    assert!(s.notices_since(mark).iter().all(|notice| !notice.text.contains("time slider is off")));

    // The camera stays fixed, so each animation export has the same two frames. Changing only the
    // slider proves animation.export's copy of the current map time reaches its graphics text.
    let animation = dir.0.join("animation.zip");
    s.run("animation.export", &json!({"path": animation, "fps": 1, "width": 320, "height": 200})).unwrap();
    let animation_frames = rustgis_data::zip::read(&std::fs::read(animation).unwrap()).unwrap();
    assert_eq!(animation_frames.len(), 2);
    assert_eq!(animation_frames.first().map(|frame| &frame.1), animation_frames.get(1).map(|frame| &frame.1), "the camera is fixed");
    assert_ne!(animation_off_frames.first().map(|frame| &frame.1), animation_frames.first().map(|frame| &frame.1));

    let time_export = dir.0.join("time.zip");
    let mark = s.notice_mark();
    s.run("time.export", &json!({"path": time_export, "width": 320, "height": 200})).unwrap();
    let time_frames = rustgis_data::zip::read(&std::fs::read(time_export).unwrap()).unwrap();
    assert_eq!(time_frames.len(), 2);
    assert_ne!(time_frames.first().map(|frame| &frame.1), time_frames.get(1).map(|frame| &frame.1));
    assert!(s.notices_since(mark).iter().all(|notice| !notice.text.contains("time slider is off")));
}
