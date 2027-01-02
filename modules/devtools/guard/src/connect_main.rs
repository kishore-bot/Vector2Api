//! `vector2 connect`: a coding agent learns this app, in one command.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

use std::process::ExitCode;

use v2_devtools_core::escape;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match v2_guard::setup::connect(&args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("error: {}", escape(&error.to_string()));
            ExitCode::FAILURE
        }
    }
}
