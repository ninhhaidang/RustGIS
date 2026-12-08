//! A relative `path` in a command is read from the saved project's folder, and with no saved
//! project from the folder `rustgis-cli run` is run in; `--project`, `--data` and `--save` are
//! always read from that folder, as the shell typed them (#3390).

use crate::{TempDir, command};

const GEOJSON: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;

#[test]
fn a_commands_relative_path_is_read_beside_the_project() {
    let dir = TempDir::new("relative-paths");
    let (here, project) = (dir.0.join("rel"), dir.0.join("proj"));
    std::fs::create_dir_all(&here).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(here.join("pts.geojson"), GEOJSON).unwrap();
    std::fs::write(here.join("more.geojson"), GEOJSON).unwrap();
    let run = |args: &[&str]| {
        let out = command(&dir, args).current_dir(&here).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    // No project yet: a command's relative path is in the folder the run was started in.
    run(&[
        "run",
        "--data",
        "pts.geojson",
        "--cmd",
        r#"share.exportLayer={"layer":"pts","path":"here.geojson"}"#,
        "--save",
        "../proj/proj.rgis",
    ]);
    assert!(here.join("here.geojson").is_file() && project.join("proj.rgis").is_file());
    // With the project opened, it is beside the project, and the answer gives the full path; a
    // `--data` given after `--project` is still read from the run's folder.
    let out = run(&[
        "run",
        "--project",
        "../proj/proj.rgis",
        "--data",
        "more.geojson",
        "--cmd",
        r#"share.exportLayer={"layer":"more","path":"beside.geojson"}"#,
    ]);
    assert!(project.join("beside.geojson").is_file() && !here.join("beside.geojson").exists(), "{out}");
    let full = project.join("beside.geojson").canonicalize().unwrap();
    let said: serde_json::Value = serde_json::Deserializer::from_str(&out).into_iter().next().unwrap().unwrap();
    let path = said["path"].as_str().unwrap_or_else(|| panic!("{out}"));
    assert_eq!(std::path::Path::new(path).canonicalize().unwrap(), full, "{out}");
    assert!(std::path::Path::new(path).is_absolute(), "{out}");
}
