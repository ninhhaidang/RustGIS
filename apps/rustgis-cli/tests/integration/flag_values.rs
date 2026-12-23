//! A flag that takes a value and gets none, and a `render` size that isn't a number, are refused
//! with status 2 instead of being ignored (#2917), and so is one joined to its value with `=`.

use super::{TempDir, command};
use std::process::Output;

fn cli(dir: &TempDir, args: &[&str]) -> Output {
    command(dir, args).output().unwrap()
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_flag_without_its_value_is_refused_not_ignored() {
    let dir = TempDir::new("flag-values");
    let cases: [(&[&str], &str); 12] = [
        (&["run", "--cmd", "gp.threads", "--save"], "run --save: expected a value"),
        (&["run", "--cmd", "gp.threads", "--save", "--cmd", "gp.threads"], "run --save: expected a value, found the option --cmd"),
        (&["run", "--data"], "run --data: expected a value"),
        (&["run", "--cmd"], "run --cmd: expected a value"),
        (&["run", "--plugin"], "run --plugin: expected a value"),
        (&["run", "--worldview"], "run --worldview: expected a value"),
        (&["run", "--save", ""], "run --save: expected a value"),
        (&["render", "a.geojson", "o.png", "--basemap"], "render --basemap: expected a value"),
        (&["logo", "l.png", "--size"], "logo --size: expected a value"),
        (&["mcp", "--save"], "mcp --save: expected a value"),
        (&["mcp", "--attach", "5000", "--timeout"], "mcp --timeout: expected a value"),
        (&["plugins", "list", "--registry"], "plugins --registry: expected a value"),
    ];
    for (args, want) in cases {
        let out = cli(&dir, args);
        let err = said(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(want), "{args:?}: {err}");
    }
    // The flag that followed `--save` was never taken as the file to save.
    assert!(!dir.0.join("--cmd").exists(), "a project was saved as --cmd");
}

#[test]
fn the_flags_with_a_check_further_on_are_refused_up_front_too() {
    let dir = TempDir::new("flag-values-late");
    // These once passed the up-front check: `mcp-register` refused them with status 1 after
    // plugins loaded, and `--threads` and `--image` only after plugins loaded and a worldview
    // may have been downloaded.
    let cases: [(&[&str], &str); 9] = [
        (&["mcp-register", "--client"], "mcp-register --client: expected a value"),
        (&["mcp-register", "--name"], "mcp-register --name: expected a value"),
        (&["mcp-register", "--port"], "mcp-register --port: expected a value"),
        (&["mcp-register", "--client", "--name", "x"], "mcp-register --client: expected a value, found the option --name"),
        (&["run", "--threads"], "run --threads: expected a value"),
        (&["render", "a.geojson", "o.png", "--threads"], "render --threads: expected a value"),
        (&["ask", "hello", "--threads", "--yes"], "ask --threads: expected a value, found the option --yes"),
        (&["ask", "hello", "--image"], "ask --image: expected a value"),
        (&["mcp", "--attach", "5000", "--threads"], "mcp --threads: expected a value"),
    ];
    for (args, want) in cases {
        let out = cli(&dir, args);
        let err = said(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(want), "{args:?}: {err}");
    }
}

const POINT: &str =
    r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;

#[test]
fn a_flag_joined_to_its_value_is_refused_before_anything_runs() {
    let dir = TempDir::new("flag-joined");
    std::fs::write(dir.0.join("pt.geojson"), POINT).unwrap();
    let cases: [(&[&str], &str); 4] = [
        (&["run", "--cmd", "gp.threads", "--save=out.rgis"], "run --save: give the value after a space, as --save VALUE"),
        // Each occurrence is looked at, and the well-formed `--save` isn't written either.
        (
            &["run", "--data", "pt.geojson", "--data=pt.geojson", "--save", "spaced.rgis"],
            "run --data: give the value after a space, as --data VALUE",
        ),
        (
            &["render", "pt.geojson", "out.png", "--worldview", "default", "--height", "64", "--width=64"],
            "render --width: give the value after a space, as --width VALUE",
        ),
        (&["explain", "dropped.ring", "--save=out.rgis"], "explain --save: give the value after a space, as --save VALUE"),
    ];
    for (args, want) in cases {
        let out = cli(&dir, args);
        let err = said(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(want), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?} ran");
    }
    for file in ["out.rgis", "spaced.rgis", "out.png"] {
        assert!(!dir.0.join(file).exists(), "{file} was written");
    }
}

#[test]
fn an_equals_sign_elsewhere_still_works() {
    let dir = TempDir::new("flag-equals");
    std::fs::write(dir.0.join("a=b.geojson"), POINT).unwrap();
    let out = cli(
        &dir,
        &[
            "run",
            "--threads=1",
            "--read-budget-mib=64",
            "--strict",
            "--allow=dropped",
            "--worldview",
            "default",
            "--data",
            "a=b.geojson",
            "--cmd",
            r#"share.exportMap={"path":"m=1.png","width":64,"height":40}"#,
            "--save",
            "out=1.rgis",
        ],
    );
    let err = said(&out);
    assert!(out.status.success(), "{err}");
    assert!(dir.0.join("m=1.png").is_file() && dir.0.join("out=1.rgis").is_file(), "{err}");
}

#[test]
fn a_dimension_that_is_not_a_positive_number_is_refused() {
    let dir = TempDir::new("dimensions");
    for flag in ["--width", "--height", "--dpi"] {
        for bad in ["abc", "NaN", "inf", "1e400", "0", "-5"] {
            let out = cli(&dir, &["render", "in.geojson", "out.png", flag, bad]);
            let err = said(&out);
            assert_eq!(out.status.code(), Some(2), "{flag} {bad}: {err}");
            assert!(err.contains(&format!("render {flag} {bad}: expected a positive number")), "{flag} {bad}: {err}");
        }
    }
    assert!(!dir.0.join("out.png").exists());
}

#[test]
fn well_formed_flags_render_and_say_nothing() {
    let dir = TempDir::new("render-clean");
    std::fs::write(
        dir.0.join("pt.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    let out = cli(&dir, &["render", "pt.geojson", "out.png", "--worldview", "default", "--width", "64", "--height", "64", "--dpi", "96"]);
    let err = said(&out);
    assert!(out.status.success(), "{err}");
    assert!(dir.0.join("out.png").exists());
    assert!(!err.contains("expected a value") && !err.contains("positive number") && !err.contains("a side takes"), "{err}");
}

#[test]
fn a_side_past_its_limit_is_said() {
    let dir = TempDir::new("side-limit");
    std::fs::write(
        dir.0.join("pt.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    // 100000 pixels wide is limited to 8000, and the program says so; 8 is raised to 16.
    let out =
        cli(&dir, &["render", "pt.geojson", "out.png", "--worldview", "default", "--width", "100000", "--height", "8", "--dpi", "48"]);
    let err = said(&out);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("rustgis-cli: --width 100000: using 8000 points, the most a side takes (16 to 8000)"), "{err}");
    assert!(err.contains("rustgis-cli: --height 8: using 16 points, the least a side takes (16 to 8000)"), "{err}");
}
