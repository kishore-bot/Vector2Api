//! What release and uat do not need. A short fixed list, never a guess from imports:
//! codecs, `ast`, `inspect` and others are loaded by name.

use std::fs;

use super::{Stage, files_below, remove};
use crate::platform::Platform;

/// Parts of the standard library that a server does not use.
const LIBRARY: [&str; 9] = ["test", "tkinter", "idlelib", "turtledemo", "turtle.py", "ensurepip", "pydoc_data", "venv", "EXTERNALLY-MANAGED"];
const LINUX: [&str; 2] = ["python/include", "python/share"];
const WINDOWS: [&str; 5] = ["python/include", "python/libs", "python/tcl", "python/Scripts", "python/pythonw.exe"];
/// Starts of names in `python/lib`. The interpreter holds its own code, so nothing
/// opens libpython.
const LINUX_LIBRARIES: [&str; 8] = ["libpython", "libtcl", "libtk", "tcl", "tk", "itcl", "thread", "pkgconfig"];
/// Starts of names of compiled parts, in `lib-dynload` or `DLLs`.
const COMPILED: [&str; 11] = [
    "_tkinter", "_test", "_ctypes_test", "_xxtestfuzz", "xxlimited", "xxsubtype", "tcl", "tk", "zlib1", "libtommath", "sqlite3_test",
];
const TYPE_AND_HEADER: [&str; 6] = ["pyi", "h", "hpp", "pxd", "a", "lib"];

/// # Errors
/// A file stays that should go.
pub fn python(stage: &Stage, platform: Platform, short: &str) -> Result<(), String> {
    let library = platform.library(short);
    for name in LIBRARY {
        remove(&stage.at(&format!("{library}/{name}")))?;
    }
    let (fixed, compiled): (&[&str], _) = match platform {
        Platform::Linux => (&LINUX, format!("{library}/lib-dynload")),
        Platform::Windows => (&WINDOWS, "python/DLLs".to_owned()),
    };
    for name in fixed {
        remove(&stage.at(name))?;
    }
    starting_with(stage, &compiled, &COMPILED)?;
    if platform == Platform::Linux {
        starting_with(stage, "python/lib", &LINUX_LIBRARIES)?;
        // The makefile of Python, for compilers.
        starting_with(stage, &library, &["config-"])?;
        let real = format!("python{short}");
        for entry in fs::read_dir(stage.at("python/bin")).into_iter().flatten().flatten() {
            if entry.file_name().to_str() != Some(&real) {
                remove(&entry.path())?;
            }
        }
    }
    Ok(())
}

fn starting_with(stage: &Stage, folder: &str, starts: &[&str]) -> Result<(), String> {
    for entry in fs::read_dir(stage.at(folder)).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if starts.iter().any(|start| name.starts_with(start)) {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// Tests, type files and headers of the installed packages.
///
/// # Errors
/// A file stays that should go.
pub fn packages(stage: &Stage, site: &str) -> Result<(), String> {
    for (rel, path) in files_below(&stage.at(site))? {
        let spare = path.extension().is_some_and(|end| TYPE_AND_HEADER.iter().any(|one| end == *one));
        // `tests` of a package. A folder `test` may be code, as in django.test.
        if spare || rel.split('/').rev().skip(1).any(|folder| folder == "tests") {
            remove(&path)?;
        }
    }
    Ok(())
}

/// Translated files of other times and places.
///
/// # Errors
/// A file stays that should go.
pub fn caches(stage: &Stage) -> Result<(), String> {
    for (rel, path) in files_below(&stage.root)? {
        if rel.ends_with(".pyc") {
            remove(&path)?;
        }
    }
    Ok(())
}
