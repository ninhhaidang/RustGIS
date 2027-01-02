//! Writes the page of saved-file capabilities (`rustgis_engine::project::capability_list::PATH`).
//! Run through `cargo xtask capabilities`.

use std::path::Path;
use std::process::ExitCode;

use rustgis_engine::project::capability_list;

/// Rewrites the page; fails when it can't be written.
fn main() -> ExitCode {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(capability_list::PATH);
    match std::fs::write(&path, capability_list::page()) {
        Ok(()) => {
            println!("wrote {}", capability_list::PATH);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {e}", capability_list::PATH);
            ExitCode::FAILURE
        }
    }
}
