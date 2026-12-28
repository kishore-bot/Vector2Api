//! `vector2 format`: lays out Python, sorts its imports and removes what is
//! certainly unused. Ruff's crates do the reading and the layout. A file is only
//! written after its new text has been compared with the old one.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod args;
mod files;
mod gate;
mod pipeline;
mod project;
mod report;
mod ruff;
mod run;
mod settings;
mod write;

#[cfg(test)]
mod tests;

use std::process::ExitCode;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if matches!(words.first().map(String::as_str), Some("--help" | "-h" | "help")) {
        println!("{}", args::HELP);
        return ExitCode::SUCCESS;
    }
    // A broken command line must answer `--json` readers in their form too.
    let json = words.iter().any(|word| word == "--json");
    let ran = args::parse(&words).and_then(|args| run::run(&args));
    match ran {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            if json {
                println!("{}", report::failure(&why));
            }
            eprintln!("error: {}", v2_devtools_core::escape(&why));
            ExitCode::from(run::FAILED)
        }
    }
}
