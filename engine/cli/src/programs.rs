//! `vector2 NAME ARGS` for a program of a module: starts it from the `bin` folder
//! of the same environment. The app is not imported, vector.toml is not read and
//! no module is loaded, so it works when the app is broken.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::catalog::{self, Module, ModuleProgram};

/// The program that the word names, with its module.
#[must_use]
pub fn find(word: &str) -> Option<(&'static Module, &'static ModuleProgram)> {
    catalog::MODULES
        .iter()
        .find_map(|module| module.programs.iter().find(|program| program.name == word).map(|found| (module, found)))
}

/// The programs that can be installed, for `--help`.
#[must_use]
pub fn help() -> String {
    let mut text = String::new();
    for module in catalog::MODULES.iter().filter(|module| module.state != catalog::State::Planned) {
        for program in module.programs {
            if text.is_empty() {
                text.push_str("\nPrograms of modules (vector2 install NAME first):\n");
            }
            text.push_str(&format!("  vector2 {}  {}\n", program.name, program.about));
        }
    }
    text
}

/// The file of the program beside `python`, the interpreter that runs `vector2`.
fn file_of(python: &Path, program: &str) -> PathBuf {
    let name = format!("{program}{}", std::env::consts::EXE_SUFFIX);
    python.parent().map_or_else(|| PathBuf::from(&name), |bin| bin.join(&name))
}

/// Runs the program with `args` as they are. Its input, output and exit code are
/// its own: on Unix it takes the place of this process.
///
/// # Errors
/// The module is not installed, or the program cannot be started.
pub fn run(python: &Path, module: &Module, program: &ModuleProgram, args: &[OsString]) -> Result<i32, String> {
    let file = file_of(python, program.program);
    if !file.is_file() {
        let name = module.id();
        return Err(format!("the command {} needs the module {name}. Run: vector2 install {name}", program.name));
    }
    let mut command = Command::new(&file);
    command.args(args);
    let failed = |error: std::io::Error| format!("{} cannot start: {error}", file.display());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // `exec` only returns when it failed.
        Err(failed(command.exec()))
    }
    #[cfg(not(unix))]
    {
        let status = command.status().map_err(failed)?;
        Ok(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_beside_the_python_that_runs() {
        let file = file_of(Path::new("venv/bin/python"), "v2-guard");
        assert_eq!(file.parent(), Some(Path::new("venv/bin")));
        assert!(file.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("v2-guard")));
    }

    #[test]
    fn no_program_has_the_name_of_a_command() {
        for module in catalog::MODULES {
            for program in module.programs {
                assert!(catalog::commands(program.name).is_empty(), "{} is also a command", program.name);
            }
        }
    }
}
