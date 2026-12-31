//! Calls of `git`, made so that the settings of a project cannot run programs
//! or change what is shown.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The tree of a repository without a commit.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

pub fn run(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let mut command = Command::new("git");
    // An agent's shell may point git somewhere else. Only the index of a
    // running commit stays, which a pre-commit hook must read.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("GIT_") && text != "GIT_INDEX_FILE" {
            command.env_remove(&name);
        }
    }
    command
        .arg("--no-replace-objects")
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=off"])
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(Stdio::null());
    let out = command.output()?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let why = String::from_utf8_lossy(&out.stderr);
    let why = why.lines().next().unwrap_or("git failed");
    Err(io::Error::other(format!("git {}: {why}", args.first().unwrap_or(&""))))
}

/// The top folder of the repository that holds `from`.
pub fn root(from: &Path) -> io::Result<PathBuf> {
    let out = run(from, &["rev-parse", "--show-toplevel"]).map_err(|error| {
        io::Error::other(format!("run this inside a Git repository (git init): {error}"))
    })?;
    let text = String::from_utf8_lossy(&out);
    Ok(PathBuf::from(text.trim_end_matches(['\n', '\r'])))
}

/// The id of a commit, or the empty tree when the repository has none yet.
pub fn commit(root: &Path, name: Option<&str>) -> io::Result<String> {
    let spec = format!("{}^{{commit}}", name.unwrap_or("HEAD"));
    match run(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &spec]) {
        Ok(out) => Ok(String::from_utf8_lossy(&out).trim().to_owned()),
        Err(_) if name.is_none() => Ok(EMPTY_TREE.to_owned()),
        Err(_) => Err(io::Error::other(format!("there is no commit {spec}. Name an existing one"))),
    }
}

/// The bytes of a file as it was in `commit`, or None when it was not there.
pub fn file_of(root: &Path, commit: &str, path: &str) -> Option<Vec<u8>> {
    run(root, &["cat-file", "blob", &format!("{commit}:{path}")]).ok()
}

/// The Python files that the next commit holds.
pub fn tracked(root: &Path) -> Vec<String> {
    let out = run(root, &["ls-files", "-z", "--", "*.py"]).unwrap_or_default();
    let names = out.split(|byte| *byte == 0).filter(|name| !name.is_empty());
    names.map(|name| String::from_utf8_lossy(name).into_owned()).collect()
}

/// Files that git is told not to look at (`assume-unchanged`, `skip-worktree`).
pub fn hidden(root: &Path) -> io::Result<Vec<String>> {
    let out = run(root, &["ls-files", "-v", "-z"])?;
    Ok(out
        .split(|byte| *byte == 0)
        .filter(|entry| entry.first().is_some_and(|tag| tag.is_ascii_lowercase() || *tag == b'S'))
        .filter_map(|entry| entry.get(2..))
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}
