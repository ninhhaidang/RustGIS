//! Consolidated integration tests (one binary per crate to cut link time in CI).

mod flag_values;
mod mcp;
mod memory_override;
mod plugin_paths;
mod read_budget;
mod relative_paths;
mod reproducible_exports;
mod save_target;
mod saved_secrets;
mod strict;
mod threads;
mod unicode_paths;

use std::path::PathBuf;
use std::process::Command;

/// A temporary folder the program runs in, removed even when an assertion fails.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("rustgis-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn command(dir: &TempDir, args: &[&str]) -> Command {
    // The program's settings, plugins, data and cache folders are the test's own, so no installed
    // plugin or setting of the person running the test is read, and `RUSTGIS_WORLDVIEW` doesn't
    // choose a view to download. (`--no-plugins` would sit where `render` and `logo` read their
    // first argument.)
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustgis-cli"));
    command
        .current_dir(&dir.0)
        .env("RUSTGIS_CONFIG_DIR", dir.0.join("config"))
        .env("RUSTGIS_PLUGINS_DIR", dir.0.join("plugins"))
        .env("RUSTGIS_APP_DATA_DIR", dir.0.join("data"))
        .env("RUSTGIS_CACHE_DIR", dir.0.join("cache"))
        .env_remove("RUSTGIS_WORLDVIEW")
        .args(args);
    command
}
