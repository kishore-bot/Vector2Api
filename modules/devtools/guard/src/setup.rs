//! The files that tell an agent about the context server and the hooks. Shown
//! first; written only with `--write`. A file that is there is only appended to
//! (text and TOML) or left alone with the lines to add (JSON).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use v2_devtools_core::git;

use crate::hook::CLIENTS;
use crate::{person, places};

mod files;
mod server;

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

/// One file, what is there now, and what to do with it.
struct Planned {
    shown: String,
    path: PathBuf,
    step: Step,
}

fn planned(root: &Path, parts: Vec<files::Part>) -> io::Result<Vec<Planned>> {
    let one = |part: files::Part| {
        let path = root.join(&part.path);
        safe(root, &path)?;
        let have = match fs::read_to_string(&path) {
            Ok(have) => Some(have),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let shown = part.path.display().to_string().replace('\\', "/");
        let step = step(&shown, have.as_deref(), &part.text, part.marker);
        Ok(Planned { shown, path, step })
    };
    parts.into_iter().map(one).collect()
}

/// The hook of Git, which every commit passes.
fn of_git(root: &Path) -> io::Result<Vec<files::Part>> {
    let out = git::run(root, &["rev-parse", "--git-path", "hooks/pre-commit"])?;
    let path = PathBuf::from(String::from_utf8_lossy(&out).trim());
    // The guard itself, also when `v2-connect` beside it asks.
    let own = std::env::current_exe()?.with_file_name(format!("v2-guard{}", std::env::consts::EXE_SUFFIX));
    Ok(files::git(path, &own))
}

pub fn run(args: &[&str]) -> io::Result<u8> {
    let names = format!("{}, git", CLIENTS.join(", "));
    let (client, apply) = match args {
        [client] => (*client, false),
        [client, "--write"] => (*client, true),
        _ => return Err(io::Error::other(format!("vector2 guard setup CLIENT [--write]. CLIENT: {names}"))),
    };
    let (root, _) = places()?;
    let parts = match client {
        "git" => of_git(&root)?,
        _ => files::of(client).ok_or_else(|| io::Error::other(format!("name one of {names}")))?,
    };
    for one in planned(&root, parts)? {
        let shown = &one.shown;
        match &one.step {
            Step::Create(text) => println!("--- create {shown}\n{text}"),
            Step::Append(text) => println!("--- add to the end of {shown}{text}"),
            Step::ByHand(text) => println!("--- {shown} is yours: add this to it by hand\n{text}"),
            Step::Done => println!("--- {shown} already has it"),
        }
        if apply {
            write(&one.path, &one.step, client == "git")?;
        }
    }
    if !apply {
        println!("Nothing was written. Add --write to write the files.");
    }
    Ok(0)
}

const CONNECT: &str = "vector2 connect CLIENT [--yes]: lets a coding agent work with this app.

  CLIENT  claude, codex, cursor, copilot or antigravity
  --yes   write without a question

It writes the files that tell the agent about the MCP server `vector2 context`, the
checks of `vector2 guard` and how Vector2API code is written. It starts the server
once to see that it answers. Commit the files: they hold no path of your computer.";

/// `vector2 connect codex`: all of it in one command.
pub fn connect(args: &[&str]) -> io::Result<u8> {
    let (client, yes) = match args {
        [] | ["--help" | "-h" | "help"] => {
            println!("{CONNECT}");
            return Ok(0);
        }
        [client] => (*client, false),
        [client, "--yes"] | ["--yes", client] => (*client, true),
        _ => return Err(io::Error::other("one client at a time. See: vector2 connect --help")),
    };
    let parts = files::of(client).ok_or_else(|| io::Error::other(format!("name one of {}", CLIENTS.join(", "))))?;
    let server = server::beside()?;
    let (root, _) = places()?;
    // Every commit passes this one, also those of an agent without hooks.
    let hook = planned(&root, of_git(&root)?)?;
    let files = planned(&root, parts)?;
    for one in files.iter().chain(&hook) {
        match &one.step {
            Step::Create(_) => println!("  + {}", one.shown),
            Step::Append(_) => println!("  + {} (to its end)", one.shown),
            Step::ByHand(_) => println!("  ! {} is yours: it is not changed, see below", one.shown),
            Step::Done => println!("  = {} has it", one.shown),
        }
    }
    let writes = |one: &&Planned| matches!(one.step, Step::Create(_) | Step::Append(_));
    if files.iter().chain(&hook).any(|one| writes(&one)) && !yes && !person::agreed("Write these files?")? {
        println!("Nothing was written.");
        return Ok(0);
    }
    for one in files.iter() {
        write(&one.path, &one.step, false)?;
    }
    for one in hook.iter() {
        write(&one.path, &one.step, true)?;
    }
    println!("  ok  the MCP server answers ({} tools)", server::tools(&server, &root)?);
    for one in files.iter().chain(&hook) {
        if let Step::ByHand(text) = &one.step {
            println!("\nAdd this to {} yourself:\n{text}", one.shown);
        }
    }
    if !server::uv() {
        println!("\nThe files start the server with uv, which is not found here. Install it: https://docs.astral.sh/uv/");
    }
    println!("\nNow you: {}.\nThen commit these files.", files::yours(client));
    Ok(0)
}
