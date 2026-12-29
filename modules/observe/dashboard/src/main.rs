//! `vector2 dashboard`: Pulse in the terminal. It loads no app: it runs
//! `vector2 pulse` and draws what that measured, and nothing else.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod args;
mod clean;
mod draw;
mod model;
mod read;
mod run;
mod screen;
mod source;

#[cfg(test)]
mod tests;

use std::process::ExitCode;

fn start() -> Result<ExitCode, String> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let Some(args) = args::parse(&words).map_err(|why| format!("{why}\n{}", args::HELP))? else {
        print!("{}", args::HELP);
        return Ok(ExitCode::SUCCESS);
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("cannot start: {error}"))?;
    let outcome = runtime.block_on(run::run(args));
    // A read of stdin or of a child must not hold up the end.
    runtime.shutdown_background();
    outcome
}

fn main() -> ExitCode {
    match start() {
        Ok(code) => code,
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}
