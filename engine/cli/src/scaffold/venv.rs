//! `.venv` of a new app, through uv, or pip with a warning. The wheels come from the
//! folder that the developer names, or, with a released engine, from its release.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::modules::Env;
use crate::modules::installer::{self, Tool};
use crate::pythons;

/// The version of the wheel `dist` in `folder`, from its file name.
pub(super) fn wheel_version(folder: &Path, dist: &str) -> Option<String> {
    let prefix = format!("{}-", dist.replace('-', "_"));
    let mut found: Vec<String> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let rest = name.strip_suffix(".whl")?.strip_prefix(&prefix)?;
            let version = rest.split('-').next()?;
            let plain = |c: char| c.is_ascii_alphanumeric() || ".+!_".contains(c);
            (version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(plain))
                .then(|| version.to_owned())
        })
        .collect();
    found.into_iter().max_by_key(|version| by_age(version))
}

/// The parts of a version in their order: numbers as numbers, and a test version
/// (`2.0.0b9`) before the one without a letter (`2.0.0`).
fn by_age(version: &str) -> Vec<(u8, u64, String)> {
    let mut parts = Vec::new();
    let mut rest = version;
    while let Some(first) = rest.chars().next() {
        let digits = first.is_ascii_digit();
        let end = rest.find(|c: char| c.is_ascii_digit() != digits || c == '.').unwrap_or(rest.len()).max(1);
        let (part, more) = rest.split_at(end);
        match part {
            "." => {}
            _ if digits => parts.push((3, part.parse().unwrap_or(u64::MAX), String::new())),
            // `+local` and `.post` come after the plain version, letters before it.
            _ => parts.push((if part.starts_with(['+', 'p']) { 2 } else { 0 }, 0, part.to_owned())),
        }
        rest = more;
    }
    parts.push((1, 0, String::new()));
    parts
}

fn python_of(folder: &Path) -> PathBuf {
    let venv = folder.join(".venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// Makes `folder/.venv` with the Python that runs the command.
pub(super) fn create(python: &str, folder: &Path) -> Result<Tool, String> {
    let tool = installer::detect();
    let venv = folder.join(".venv");
    let mut args: Vec<OsString> = Vec::new();
    let program = match tool {
        Tool::Uv => {
            args.extend(["venv", "--python", python].map(OsString::from));
            "uv"
        }
        Tool::Pip => {
            println!("warning: uv was not found, using venv and pip, which are slower. {}", installer::UV_HINT);
            args.extend(["-m", "venv"].map(OsString::from));
            python
        }
    };
    args.push(venv.into_os_string());
    let out = Command::new(program)
        .args(&args)
        .output()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    if out.status.success() {
        return Ok(tool);
    }
    Err(format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
}

/// Installs the wheels `specs` of the folder `from` into the `.venv` of `folder`.
pub(super) fn install(tool: Tool, folder: &Path, specs: &[String], from: &Path) -> Result<(), String> {
    installer::install(tool, &env_of(folder), specs, from)
}

/// The same with the engine and the modules of a release.
pub(super) fn install_release(tool: Tool, folder: &Path, specs: &[String]) -> Result<(), String> {
    installer::install_release(tool, &env_of(folder), specs)
}

fn env_of(folder: &Path) -> Env {
    Env {
        // Only installs into it: the version is not asked for.
        version: pythons::NEWEST,
        python: python_of(folder).display().to_string(),
        folder: folder.to_path_buf(),
        package: PathBuf::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::by_age;

    #[test]
    fn a_newer_version_comes_after_an_older_one() {
        let order = ["1.9.0", "2.0.0a3", "2.0.0b9", "2.0.0b10", "2.0.0rc1", "2.0.0", "2.0.0.post1", "2.0.1b1", "2.0.1", "2.0.10"];
        assert!(order.windows(2).all(|pair| by_age(pair[0]) < by_age(pair[1])), "{order:?}");
    }
}
