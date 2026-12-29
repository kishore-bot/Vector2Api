//! The files that tell an agent about the context server and the hooks. Shown
//! first; written only with `--write`. A file that is there is only appended to
//! (text and TOML) or left alone with the lines to add (JSON).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use v2_devtools_core::git;

use crate::places;

mod files;

/// What to do with one file.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Create(String),
    Append(String),
    /// The person adds these lines: the guard does not rewrite their JSON.
    ByHand(String),
    Done,
}

/// `have`: the file now. `marker`: a text that shows the part is already there.
pub fn step(path: &str, have: Option<&str>, part: &str, marker: &str) -> Step {
    match have {
        None => Step::Create(part.to_owned()),
        Some(have) if have.contains(marker) => Step::Done,
        Some(_) if path.ends_with(".json") || path.ends_with("pre-commit") => {
            Step::ByHand(part.to_owned())
        }
        Some(have) => {
            let gap = if have.ends_with('\n') { "\n" } else { "\n\n" };
            Step::Append(format!("{gap}{part}"))
        }
    }
}

/// A link could lead the write out of the project.
fn safe(root: &Path, path: &Path) -> io::Result<()> {
    for part in path.ancestors().take_while(|part| part.starts_with(root) && *part != root) {
        if fs::symlink_metadata(part).is_ok_and(|info| info.is_symlink()) {
            return Err(io::Error::other(format!("{} is a link. Set it up by hand", part.display())));
        }
    }
    Ok(())
}

fn write(path: &Path, step: &Step, executable: bool) -> io::Result<()> {
    let text = match step {
        Step::Create(text) | Step::Append(text) => text,
        _ => return Ok(()),
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut options = fs::OpenOptions::new();
    match step {
        Step::Create(_) => options.write(true).create_new(true),
        _ => options.append(true),
    };
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, if executable { 0o755 } else { 0o644 });
    #[cfg(not(unix))]
    let _ = executable;
    options.open(path)?.write_all(text.as_bytes())
}

pub fn run(args: &[&str]) -> io::Result<u8> {
    let (client, apply) = match args {
        [client] => (*client, false),
        [client, "--write"] => (*client, true),
        _ => return Err(io::Error::other("vector2 guard setup claude|codex|copilot|git [--write]")),
    };
    let (root, _) = places()?;
    let parts = match client {
        "git" => {
            let out = git::run(&root, &["rev-parse", "--git-path", "hooks/pre-commit"])?;
            let path = PathBuf::from(String::from_utf8_lossy(&out).trim());
            files::git(path, &std::env::current_exe()?)
        }
        _ => files::of(client)
            .ok_or_else(|| io::Error::other("name claude, codex, copilot or git"))?,
    };
    for part in parts {
        let path = root.join(&part.path);
        safe(&root, &path)?;
        let have = match fs::read_to_string(&path) {
            Ok(have) => Some(have),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let shown = part.path.display().to_string();
        let step = step(&shown, have.as_deref(), &part.text, part.marker);
        match &step {
            Step::Create(text) => println!("--- create {shown}\n{text}"),
            Step::Append(text) => println!("--- add to the end of {shown}{text}"),
            Step::ByHand(text) => println!("--- {shown} is yours: add this to it by hand\n{text}"),
            Step::Done => println!("--- {shown} already has it"),
        }
        if apply {
            write(&path, &step, client == "git")?;
        }
    }
    if !apply {
        println!("Nothing was written. Add --write to write the files.");
    }
    Ok(0)
}
