//! Runs uv (the primary tool) or pip to add and remove wheels in the Python
//! that runs the command. Every name and path is its own argument: nothing
//! goes through a shell.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use super::env::Env;

pub const UV_HINT: &str = "Install uv: https://docs.astral.sh/uv/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Uv,
    Pip,
}

/// uv when it is on the PATH, else pip.
pub fn detect() -> Tool {
    match Command::new("uv").arg("--version").output() {
        Ok(out) if out.status.success() => Tool::Uv,
        _ => Tool::Pip,
    }
}

/// Adds the wheels of the folder `from`. The index is never asked: the names of
/// the modules are not registered there, so anybody could offer a file under one.
/// Errors carry the last lines of the tool's output.
pub fn install(tool: Tool, env: &Env, specs: &[String], from: &Path) -> Result<(), String> {
    let mut args: Vec<OsString> = Vec::new();
    let program = match tool {
        Tool::Uv => {
            args.extend(["pip", "install", "--python"].map(OsString::from));
            args.push(OsString::from(&env.python));
            "uv"
        }
        Tool::Pip => {
            args.extend(["-m", "pip", "install"].map(OsString::from));
            &env.python
        }
    };
    args.extend(["--no-index", "--find-links"].map(OsString::from));
    args.push(from.as_os_str().to_owned());
    args.extend(specs.iter().map(OsString::from));
    run(program, &args)
}

/// Removes the wheels by their names (`vector2api-NAME`).
pub fn uninstall(tool: Tool, env: &Env, dists: &[String]) -> Result<(), String> {
    let mut args: Vec<OsString> = Vec::new();
    let program = match tool {
        Tool::Uv => {
            args.extend(["pip", "uninstall", "--python"].map(OsString::from));
            args.push(OsString::from(&env.python));
            "uv"
        }
        Tool::Pip => {
            args.extend(["-m", "pip", "uninstall", "-y"].map(OsString::from));
            &env.python
        }
    };
    args.extend(dists.iter().map(OsString::from));
    run(program, &args)
}

/// Runs the tool. Its output is shown only when it fails.
fn run(program: &str, args: &[OsString]) -> Result<(), String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let mut lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let keep = lines.len().saturating_sub(8);
    let tail: Vec<&str> = lines.split_off(keep);
    Err(format!("{program} failed:\n{}", tail.join("\n")))
}
