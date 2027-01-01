//! `vector2 build`: puts Python, the engine, the modules in use, the libraries and
//! the app into one file for a server. It changes nothing in the project: it works in
//! a temporary folder of its own and writes only the package into `--out`.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod about;
mod app_files;
mod archive;
mod args;
mod environment;
mod make;
mod names;
mod platform;
mod project;
mod report;
mod scripts;
mod service;
mod settings;
mod stage;
mod tools;
mod trial;

use std::process::ExitCode;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args_os().skip(1).map(|word| word.to_string_lossy().into_owned()).collect();
    if matches!(words.first().map(String::as_str), Some("--help" | "-h" | "help")) {
        println!("{}", args::HELP);
        return ExitCode::SUCCESS;
    }
    // A broken command line must answer `--json` readers in their form too.
    let json = words.iter().any(|word| word == "--json");
    match args::parse(&words).and_then(|args| make::package(&args)) {
        Ok(report) => {
            match json {
                true => println!("{}", report.json()),
                false => print!("{}", report::clean(&report.text())),
            }
            match report.trial {
                trial::Trial::Failed(_) => ExitCode::from(2),
                _ => ExitCode::SUCCESS,
            }
        }
        Err(why) => {
            if json {
                println!("{}", report::failure(&why));
            }
            eprintln!("error: {}", report::clean(&why));
            ExitCode::FAILURE
        }
    }
}
