//! A layout grid's step too fine for its map frame (#4068): an export draws it wider and says so.

use super::*;
use rustgis_data::loss::LossCode;

/// Removes the directory when dropped, a failing test's too.
struct Removed(std::path::PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_export_says_a_graticule_step_it_widened_once_and_a_step_that_fits_says_nothing() {
    let dir = std::env::temp_dir().join(format!("rustgis-4068-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _removed = Removed(dir.clone());
    for (step, widened) in [(30.0, false), (0.01, true)] {
        let mut s = world();
        s.run("layout.new", &json!({"template": "map"})).unwrap();
        s.run("layout.addElement", &json!({"kind": "grid", "step": step})).unwrap();
        for ext in ["png", "svg", "pdf"] {
            let mark = s.notice_mark();
            s.run("layout.export", &json!({"path": dir.join(format!("page.{ext}")), "dpi": 48})).unwrap();
            let coded: Vec<_> =
                s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ChangedGridStep)).map(|n| n.text.clone()).collect();
            if widened {
                assert_eq!(coded.len(), 1, "{ext}: {coded:?}");
                assert!(coded[0].contains("step of 0.01° is too fine for its map frame"), "{ext}: {}", coded[0]);
                assert!(coded[0].contains("Layout \"Layout\", Map Frame ("), "named by its frame: {}", coded[0]);
            } else {
                assert!(coded.is_empty(), "{ext}: {coded:?}");
            }
        }
    }
}
