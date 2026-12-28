//! `vector2 task`: what a coding agent may change now. A person starts and ends
//! it at a terminal; while it runs, `vector2 guard` refuses other files.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

use std::io;
use std::process::ExitCode;

use v2_devtools_core::task::{self, Task, clean};
use v2_devtools_core::{change, escape, git, state};
use v2_guard::{person, places, store};

const HELP: &str = "vector2 task: the files an agent may change now.

  start \"refunds of orders\" --allow features/orders [--allow PATH]...
  show
  end

start and end need a person at a terminal. Checks are those of vector2 guard;
run your tests as you always do.";

const MOST_ALLOWED: usize = 64;

fn start(name: &str, rest: &[&str]) -> io::Result<()> {
    let mut allow = Vec::new();
    let mut rest = rest.iter();
    while let Some(word) = rest.next() {
        let path = (*word == "--allow").then(|| rest.next()).flatten().and_then(|path| clean(path));
        allow.push(path.ok_or_else(|| {
            io::Error::other("write --allow PATH with a path inside the project, without `..`")
        })?);
    }
    let fine = !name.is_empty() && name.chars().count() <= 120 && !name.chars().any(char::is_control);
    if !fine || allow.is_empty() || allow.len() > MOST_ALLOWED {
        return Err(io::Error::other("give a name of one line and 1 to 64 --allow paths"));
    }
    let (root, home) = places()?;
    let task = Task { name: name.to_owned(), allow, base: git::commit(&root, None)? };
    // Work that is not committed would count against the task.
    let open = change::read(&root, &task.base, false)?;
    if let Some(file) = open.files.iter().find(|file| !task.allows(&file.path)) {
        return Err(io::Error::other(format!(
            "{} is changed and outside --allow. Commit or stash your own work first",
            file.path
        )));
    }
    person::ask(&format!("Start the task `{}`, allowing: {}?", task.name, escape(&task.allow.join(", "))))?;
    store::start(&state::folder(&home, &root), &task)
}

fn run(args: &[&str]) -> io::Result<()> {
    match args {
        ["start", name, rest @ ..] => start(name, rest),
        ["show"] => {
            let (root, home) = places()?;
            match task::current(&state::folder(&home, &root))? {
                Some(task) => println!(
                    "{}\nallowed: {}\nsince commit {}",
                    escape(&task.name),
                    escape(&task.allow.join(", ")),
                    escape(&task.base)
                ),
                None => println!("no task is running"),
            }
            Ok(())
        }
        ["end"] => {
            let (root, home) = places()?;
            person::ask("End the task? Every file may be changed again.")?;
            store::end(&state::folder(&home, &root))
        }
        [] | ["--help" | "-h" | "help"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => Err(io::Error::other("unknown command. See vector2 task --help")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {}", escape(&error.to_string()));
            ExitCode::FAILURE
        }
    }
}
