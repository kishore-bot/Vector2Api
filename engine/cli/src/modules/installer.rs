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

/// Adds the wheels of the folder `from`. The index is not asked: the names of
/// the modules are not registered there, so anybody could offer a file under one.
/// Errors carry the last lines of the tool's output.
pub fn install(tool: Tool, env: &Env, specs: &[String], from: &Path) -> Result<(), String> {
    let folder = [OsString::from("--no-index"), OsString::from("--find-links"), from.as_os_str().to_owned()];
    add(tool, env, folder.into_iter().chain(specs.iter().map(OsString::from)))
}

/// Adds modules of a release: each spec has its address and its hash. The index is
/// not asked for anything else.
pub fn install_pinned(tool: Tool, env: &Env, specs: &[String]) -> Result<(), String> {
    add(tool, env, std::iter::once(OsString::from("--no-index")).chain(specs.iter().map(OsString::from)))
}

/// Adds the engine of a release from the public index, where its name is ours, and
/// modules with their address.
pub fn install_release(tool: Tool, env: &Env, specs: &[String]) -> Result<(), String> {
    add(tool, env, specs.iter().map(OsString::from))
}

/// Brings the engine to `spec`, such as `vector2api>=2.0.0b3`: to the newest one that
/// it allows. A test version is taken only when `spec` names one. Nothing else that is
/// installed gets another version.
pub fn upgrade_engine(tool: Tool, env: &Env, spec: &str, from: Option<&Path>) -> Result<(), String> {
    let mut args: Vec<OsString> = match tool {
        Tool::Uv => vec!["--upgrade-package".into(), "vector2api".into()],
        Tool::Pip => vec!["--upgrade".into()],
    };
    if let Some(folder) = from {
        args.extend([OsString::from("--no-index"), OsString::from("--find-links"), folder.as_os_str().to_owned()]);
    }
    args.push(spec.into());
    add(tool, env, args.into_iter())
}

fn add(tool: Tool, env: &Env, more: impl Iterator<Item = OsString>) -> Result<(), String> {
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
    // No source is ever built here: it would run foreign code.
    args.push(OsString::from("--only-binary=:all:"));
    args.extend(more);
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
