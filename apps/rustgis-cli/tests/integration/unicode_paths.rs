//! Changing only a file's path doesn't change what `render` makes (#4004): Unicode input and
//! output names render the same pixels as an ASCII control, leave the input as it was, and a
//! missing Unicode input fails without leaving an output behind.

use crate::{TempDir, command};

const GEOJSON: &str = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[4,0],[4,3],[0,0]]]}}]}"#;

/// The control first, then one name per script; composed and decomposed "café" are kept apart.
const NAMES: [&str; 7] = ["map data", "карта данных", "地图 数据", "خريطة بيانات", "caf\u{e9} map", "cafe\u{301} map", "map \u{1F30D}"];

/// Renders `input` (written to a fresh folder `case`) to `out` there; the PNG's size and pixels.
fn render(dir: &TempDir, case: usize, input: &str, out: &str) -> (u32, u32, Vec<u8>) {
    // Each case has its own folder: a file system that doesn't tell composed and decomposed names
    // apart (APFS) would otherwise find one where the other was written.
    let folder = dir.0.join(case.to_string());
    std::fs::create_dir_all(&folder).unwrap();
    let (input, out) = (folder.join(format!("{input}.geojson")), folder.join(format!("{out}.png")));
    std::fs::write(&input, GEOJSON).unwrap();
    let args = [input.to_str().unwrap(), out.to_str().unwrap(), "--worldview", "default", "--width", "64", "--height", "64"];
    let run = command(dir, &[&["render"], &args[..]].concat()).output().unwrap();
    assert!(run.status.success(), "{input:?} -> {out:?}: {}", String::from_utf8_lossy(&run.stderr));
    assert!(std::fs::read(&input).unwrap() == GEOJSON.as_bytes(), "{input:?} changed");
    let png = image::open(&out).unwrap().to_rgba8();
    (png.width(), png.height(), png.into_raw())
}

#[test]
fn unicode_paths_render_what_ascii_paths_render() {
    let dir = TempDir::new("unicode-paths");
    let control = render(&dir, 0, NAMES[0], NAMES[0]);
    assert_eq!((control.0, control.1), (64, 64));
    assert!(control.2.chunks(4).any(|p| p != &control.2[..4]), "the control drew nothing");
    let mut case = 1;
    for name in &NAMES[1..] {
        for (input, out) in [(*name, NAMES[0]), (NAMES[0], *name)] {
            assert!(render(&dir, case, input, out) == control, "{input:?} -> {out:?} differs from the ASCII control");
            case += 1;
        }
    }
}

#[test]
fn a_missing_unicode_input_fails_and_writes_nothing() {
    let dir = TempDir::new("unicode-missing");
    let (input, out) = (dir.0.join("нет файла 地图.geojson"), dir.0.join("вывод \u{1F30D}.png"));
    let run = command(&dir, &["render", input.to_str().unwrap(), out.to_str().unwrap(), "--worldview", "default"]).output().unwrap();
    assert_eq!(run.status.code(), Some(1), "a missing input should exit 1, not crash: {}", String::from_utf8_lossy(&run.stderr));
    assert!(!out.exists(), "{out:?} was written for a missing input");
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments_exit_2_without_panicking() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new("non-utf8-arg");
    let bad = OsString::from_vec(b"caf\xe9.gpkg".to_vec());
    let mut cmd = command(&dir, &["run", "--data"]);
    cmd.arg(&bad);
    let run = cmd.output().unwrap();
    let err = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(2), "non-UTF-8 arg should exit 2, not panic: {err}");
    assert!(err.contains("isn't valid Unicode"), "expected Unicode refusal message: {err}");
    assert!(!err.contains("panicked"), "CLI panicked on non-UTF-8 argument: {err}");
}
