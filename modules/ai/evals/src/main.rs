//! `vector2 eval`: starts `python -m vector2.evals` with the Python beside this
//! program, which is the one of the app's environment.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let name = if cfg!(windows) { "python.exe" } else { "python" };
    let Some(python) = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join(name))) else {
        eprintln!("error: the folder of this program cannot be found");
        return ExitCode::from(2);
    };
    let mut command = Command::new(&python);
    command.args(["-m", "vector2.evals"]).args(std::env::args_os().skip(1));
    match command.status() {
        Ok(status) => ExitCode::from(status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(2)),
        Err(error) => {
            eprintln!("error: {} cannot start: {error}", python.display());
            ExitCode::from(2)
        }
    }
}
