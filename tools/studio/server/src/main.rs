//! `vector2-studio`: the language server of the VS Code extension. All logic is
//! here; the extension only starts it and passes messages on.
//!
//! `vector2-studio` serves LSP on standard input and output.
//! `vector2-studio guard -- PROGRAM ARGS` runs one program and ends it, with all
//! it started, when the server goes away.

mod features;
mod guard;
mod lsp;
mod project;
mod read;
mod run;
mod safety;
mod server;
mod studio;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        None => server::serve(),
        Some((word, rest)) if word == "guard" => guard::run(rest),
        Some((word, _)) if word == "--version" => {
            println!("vector2-studio {}", env!("CARGO_PKG_VERSION"));
            0
        }
        // Editors pass `--stdio` to language servers.
        Some((word, _)) if word == "--stdio" => server::serve(),
        Some((word, _)) => {
            eprintln!("error: unknown option {word}. Run vector2-studio without options");
            2
        }
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
