//! Builds the library of a module with the `dist` profile, and finds the file cargo wrote.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::target::Target;

/// The file name cargo gives a cdylib on each OS.
pub fn library_file_name(os: &str, lib_name: &str) -> Result<String, String> {
    match os {
        "linux" => Ok(format!("lib{lib_name}.so")),
        "macos" => Ok(format!("lib{lib_name}.dylib")),
        "windows" => Ok(format!("{lib_name}.dll")),
        other => Err(format!(
            "cannot pack a library on {other}: only Linux, macOS and Windows are supported"
        )),
    }
}

/// The package that builds a C library (librdkafka) from its source, and the
/// standard it is built in. Said here, so that it does not depend on the default
/// of the compiler. The compiler of Visual Studio has no C23 and other words, so
/// there its default counts.
const C_CODE: &str = "v2-kafka";
const C_STANDARD: &str = "-std=gnu23";

/// Runs `cargo build --profile dist` for one package, from the repo root.
/// Cargo's output goes to stderr, so stdout stays the wheel path only.
/// `cargo build --profile dist` for one package.
fn dist_build(repo_root: &Path, package: &str, what: &[&str]) -> Command {
    let mut cargo = Command::new("cargo");
    // Named, so that a `target-dir` of a cargo config cannot send the output
    // elsewhere and leave an old library where it is read.
    cargo.args(["build", "--profile", "dist", "-p", package]).args(what).current_dir(repo_root);
    cargo.arg("--target-dir").arg(target_dir(repo_root));
    cargo
}

pub fn build_library(repo_root: &Path, package: &str) -> Result<(), String> {
    let mut cargo = dist_build(repo_root, package, &["--lib"]);
    if package == C_CODE && !Target::read()?.is_msvc() {
        let flags = std::env::var("CFLAGS").unwrap_or_default();
        cargo.env("CFLAGS", format!("{flags} {C_STANDARD}").trim_start());
    }
    let status = cargo
        .stdout(Stdio::from(std::io::stderr()))
        .status()
        .map_err(|e| format!("cannot run cargo: {e}; is it on PATH?"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "cargo build of {package} failed (see the output above); fix the build, then run v2-pack again"
        ))
    }
}

/// Builds one binary of a package, as `build_library` does, and gives its bytes.
pub fn build_program(repo_root: &Path, package: &str, program: &str) -> Result<Vec<u8>, String> {
    let status = dist_build(repo_root, package, &["--bin", program])
        .stdout(Stdio::from(std::io::stderr()))
        .status()
        .map_err(|e| format!("cannot run cargo: {e}; is it on PATH?"))?;
    if !status.success() {
        return Err(format!("cargo build of the program {program} of {package} failed (see the output above)"));
    }
    let target = Target::read()?;
    let path = target.dist(&target_dir(repo_root)).join(format!("{program}{}", target.exe()));
    fs::read(&path).map_err(|e| format!("cannot read the built program {}: {e}", path.display()))
}

/// Where cargo puts its output: `CARGO_TARGET_DIR` if set (a relative value is
/// relative to the repo root, as cargo itself does), else `<repo>/target`.
pub fn target_dir(repo_root: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                repo_root.join(path)
            }
        }
        _ => repo_root.join("target"),
    }
}

/// The bytes of the library that `build_library` just wrote.
pub fn read_library(repo_root: &Path, lib_name: &str) -> Result<Vec<u8>, String> {
    let target = Target::read()?;
    let path = target.dist(&target_dir(repo_root)).join(library_file_name(&target.os, lib_name)?);
    fs::read(&path).map_err(|e| {
        format!(
            "cannot read the built library {}: {e}. Check that the package has [lib] crate-type = [\"cdylib\"]",
            path.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_per_os() {
        assert_eq!(library_file_name("linux", "csv").as_deref(), Ok("libcsv.so"));
        assert_eq!(library_file_name("macos", "csv").as_deref(), Ok("libcsv.dylib"));
        assert_eq!(library_file_name("windows", "csv").as_deref(), Ok("csv.dll"));
    }

    #[test]
    fn cargo_writes_where_the_packer_reads() {
        // A `target-dir` of a cargo config would else send the build elsewhere,
        // and an old library of `target/` would be packed.
        let root = Path::new("repo");
        let command = dist_build(root, "v2-csv", &["--lib"]);
        let words: Vec<_> = command.get_args().collect();
        let at = words.iter().position(|word| *word == "--target-dir").expect("named");
        assert_eq!(Path::new(words[at + 1]), target_dir(root));
    }

    #[test]
    fn other_os_is_refused() {
        assert!(library_file_name("freebsd", "csv").is_err());
    }
}
