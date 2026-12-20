//! The `rustgis-cli` program: the command line in this package's library, on the program's
//! arguments.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = Vec::new();
    // `std::env::args` would panic on an argument that isn't valid Unicode.
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => args.push(arg),
            Err(arg) => {
                eprintln!(
                    "rustgis-cli: {}: an argument that isn't valid Unicode; rename the file or use a path without it",
                    arg.to_string_lossy()
                );
                return ExitCode::from(2);
            }
        }
    }
    ExitCode::from(rustgis_cli::main_with(args))
}
