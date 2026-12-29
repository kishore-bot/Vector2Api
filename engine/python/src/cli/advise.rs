//! `vector2 advise`. All of it is in `v2-advisor`; Python only says which
//! interpreter has the engine. The app is not imported into this process.

use std::path::PathBuf;

use pyo3::prelude::*;
use v2_cli::Advise;

pub(super) fn advise_command(py: Python<'_>, asked: Advise) -> i32 {
    let python: PyResult<PathBuf> = py.import("sys").and_then(|sys| sys.getattr("executable")?.extract());
    let python = match python {
        Ok(python) => python,
        Err(error) => {
            error.print(py);
            return 1;
        }
    };
    let folder = asked.target.folder();
    // The programs that it starts run in the folder of the app.
    let folder = std::path::absolute(&folder).unwrap_or(folder);
    let target = match std::path::Path::new(&asked.target.source).file_name() {
        Some(name) if asked.target.source.ends_with(".py") => {
            let name = name.to_string_lossy();
            asked.target.name.as_ref().map_or_else(|| name.to_string(), |app| format!("{name}:{app}"))
        }
        _ => asked.target.text.clone(),
    };
    let args = v2_advisor::Args {
        target,
        folder,
        flavor: asked.flavor,
        python,
        json: asked.json,
        show: asked.show,
        status: asked.status,
        allow: asked.allow,
        key_stdin: asked.key_stdin,
        ask: asked.ask,
        talk_stdin: asked.talk_stdin,
        check: asked.check,
    };
    // A model may take a minute: other threads of Python go on.
    py.detach(|| v2_advisor::run(&args))
}
