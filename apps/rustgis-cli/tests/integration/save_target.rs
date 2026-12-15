//! `run` and `ask` check their `--save` path before any work, as `mcp` does (#4603).

use super::{TempDir, command};

const EXPORT: &str = r#"share.exportMap={"path":"before.png","width":64,"height":40}"#;

/// A path that can't be saved to stops `run` before its first command, so the export before the
/// save writes no file, and nothing is saved beside a folder named with a trailing separator.
#[test]
fn run_refuses_a_save_path_before_its_commands() {
    let dir = TempDir::new("run-save-target");
    std::fs::create_dir_all(dir.0.join("out")).unwrap();
    std::fs::create_dir_all(dir.0.join("folder.rgis")).unwrap();
    for (save, said) in [
        ("out/", "run --save out/: name the project file to save to, such as out/session.rgis"),
        // Named without a separator, still the folder, not `out.rgis` beside it.
        ("out", "out is a folder; name the project file"),
        ("missing/x.rgis", "run --save missing/x.rgis: the folder "),
        ("out.txt", "run --save out.txt: a project saves to a .rgis file"),
        ("folder.rgis", "folder.rgis is a folder; name the project file"),
    ] {
        let out = command(&dir, &["run", "--sample", "--cmd", EXPORT, "--save", save]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{save}: {err}");
        assert!(err.contains(said), "{save}: {err}");
        assert!(!dir.0.join("before.png").exists(), "{save}: {err}");
    }
    assert!(!dir.0.join("out.rgis").exists());
    assert!(!dir.0.join("missing").exists());
    assert_eq!(std::fs::read_dir(dir.0.join("out")).unwrap().count(), 0);
}

/// `run` keeps saving over an existing file, as a script rerun with the same `--save` does.
#[test]
fn run_saves_over_an_existing_file() {
    let dir = TempDir::new("run-save-again");
    for _ in 0..2 {
        let out = command(&dir, &["run", "--sample", "--cmd", EXPORT, "--save", "again.rgis"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(dir.0.join("again.rgis").is_file());
    assert!(dir.0.join("before.png").is_file());
}

/// `ask` refuses before the assistant runs, so no model is asked: an existing file it didn't
/// open, as `mcp`, and a folder.
#[test]
fn ask_refuses_a_save_path_before_the_assistant() {
    let dir = TempDir::new("ask-save-target");
    let out = command(&dir, &["run", "--save", "existing.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let original = std::fs::read(dir.0.join("existing.rgis")).unwrap();
    std::fs::create_dir_all(dir.0.join("out")).unwrap();
    for (save, said) in [
        ("existing.rgis", "ask --save existing.rgis: that file exists and the session didn't open it"),
        ("out/", "ask --save out/: name the project file"),
        ("missing/x.rgis", "ask --save missing/x.rgis: the folder "),
    ] {
        // No provider is set up: a check after the assistant would fail on that instead.
        let out = command(&dir, &["ask", "--sample", "--provider", "ollama", "--save", save, "Zoom to Tokyo"]).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{save}: {err}");
        assert!(err.contains(said), "{save}: {err}");
    }
    assert_eq!(std::fs::read(dir.0.join("existing.rgis")).unwrap(), original);
    assert!(!dir.0.join("out.rgis").exists());
}

/// A call that asks no model says its own message first, and still saves over no file it
/// didn't open.
#[test]
fn ask_without_a_request_says_so_and_saves_over_nothing() {
    let dir = TempDir::new("ask-save-setup");
    let out = command(&dir, &["run", "--save", "existing.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let original = std::fs::read(dir.0.join("existing.rgis")).unwrap();
    let out = command(&dir, &["ask", "--sample", "--provider", "ollama", "--save", "existing.rgis"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    let (request, exists) = (err.find("ask needs a request"), err.find("that file exists"));
    assert!(matches!((request, exists), (Some(r), Some(e)) if r < e), "{err}");
    assert_eq!(std::fs::read(dir.0.join("existing.rgis")).unwrap(), original);
}

/// A project opened with `--data` is the session's, so its own file may be saved over, by `ask`
/// and by `mcp`. (`ask` with no request reaches its save without asking a model.)
#[test]
fn the_project_data_opened_may_be_saved_over() {
    let dir = TempDir::new("save-data-project");
    let out = command(&dir, &["run", "--save", "atlas.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = command(&dir, &["ask", "--data", "atlas.rgis", "--provider", "ollama", "--save", "atlas.rgis"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("ask needs a request") && err.contains("Saved"), "{err}");
    assert!(!err.contains("that file exists"), "{err}");
    let out = command(&dir, &["mcp", "--data", "atlas.rgis", "--save", "atlas.rgis"]).stdin(std::process::Stdio::null()).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!err.contains("that file exists"), "{err}");
    // Each project the inputs open counts, not only the last.
    std::fs::copy(dir.0.join("atlas.rgis"), dir.0.join("other.rgis")).unwrap();
    let out = command(&dir, &["mcp", "--project", "atlas.rgis", "--data", "other.rgis", "--save", "atlas.rgis"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!err.contains("that file exists"), "{err}");
}

/// The early check says what the save would: a package is written by Package Project.
#[test]
fn a_package_path_gets_the_save_command_message() {
    let dir = TempDir::new("save-package-path");
    let out = command(&dir, &["run", "--sample", "--cmd", EXPORT, "--save", "atlas.rgispkg"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("run --save atlas.rgispkg: a project saves to a .rgis file; Package Project (project.package)"), "{err}");
    assert!(!dir.0.join("before.png").exists());
}

/// The check comes before the worldview download, so a bad `--save` waits on no network.
#[test]
fn the_save_check_comes_before_the_worldview_download() {
    let dir = TempDir::new("save-before-download");
    let out = command(&dir, &["run", "--worldview", "usa", "--save", "missing/x.rgis"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("run --save missing/x.rgis: the folder "), "{err}");
    let cached = std::fs::read_dir(dir.0.join("cache")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(cached, 0, "{err}");
}
