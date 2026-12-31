//! `vector2 guard`: checks a change before it goes into Git.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

use std::io;
use std::process::ExitCode;

use v2_devtools_core::{Level, Options, Review, escape, review, rules, state};
use v2_guard::{hook, person, places, setup, store};

const HELP: &str = "vector2 guard: checks what a coding agent (or you) changed.

  check [--staged] [--base COMMIT] [--json]   show the findings. Never uses a grant
  gate                                        before a commit: checks what is staged
  grant                                       a person allows what is staged, once, 10 minutes
  rules                                       every rule with its level
  setup CLIENT|git [--write]                  show, then write, the files for an agent.
                                              All in one command: vector2 connect CLIENT
  hook CLIENT before|after|end                what the hooks of an agent call

Exit codes of check and gate: 0 fine, 1 refused, 2 a person must allow it.
What it cannot do: a program with a free shell as your user can skip the hooks,
change Git or forge the state. The guard stops mistakes, not an attacker.";

/// Files listed by `grant` before it only counts the rest.
const SHOWN: usize = 60;

fn options(args: &[&str]) -> io::Result<(Options, bool)> {
    let (mut options, mut json) = (Options::default(), false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--staged" => options.staged = true,
            "--json" => json = true,
            "--base" => {
                let base = args.next().ok_or_else(|| io::Error::other("--base needs a commit"))?;
                options.base = Some((*base).to_owned());
            }
            other => return Err(io::Error::other(format!("unknown option {other}. See --help"))),
        }
    }
    Ok((options, json))
}

fn code(found: &Review) -> u8 {
    match found.level() {
        Some(Level::Refuse) => 1,
        Some(Level::Ask) => 2,
        _ => 0,
    }
}

fn print(found: &Review) {
    for finding in &found.findings {
        println!("{}", finding.line());
    }
    println!("{} findings in {} changed files", found.findings.len(), found.files.len());
}

fn check(args: &[&str]) -> io::Result<u8> {
    let (options, json) = options(args)?;
    let (root, home) = places()?;
    let found = review(&root, &home, &options)?;
    if json {
        let answer = v2_devtools_core::finding::check_answer(&found.findings);
        println!("{}", serde_json::to_string(&answer)?);
    } else {
        print(&found);
    }
    Ok(code(&found))
}

/// What the pre-commit hook runs. The only place that uses a grant up.
fn gate() -> io::Result<u8> {
    let (root, home) = places()?;
    let found = review(&root, &home, &Options { staged: true, base: None })?;
    for finding in &found.findings {
        eprintln!("{}", finding.line());
    }
    let level = code(&found);
    if level != 2 {
        return Ok(level);
    }
    if store::spend(&state::folder(&home, &root), &found.digest, store::now())? {
        eprintln!("allowed once by a person");
        return Ok(0);
    }
    eprintln!("A person must allow this: run `vector2 guard grant` in their own terminal, then commit again.");
    Ok(2)
}

fn grant() -> io::Result<u8> {
    // Exactly what `gate` will look at, so that the two digests are the same.
    let options = Options { staged: true, base: None };
    if !person::terminal() {
        return Err(io::Error::other("only a person can grant, in an interactive terminal"));
    }
    let (root, home) = places()?;
    let found = review(&root, &home, &options)?;
    match found.level() {
        Some(Level::Refuse) => {
            print(&found);
            return Err(io::Error::other("a refused finding cannot be granted. Change the code"));
        }
        Some(Level::Ask) => {}
        _ => {
            println!("nothing staged needs a grant. Stage the change first: git add");
            return Ok(0);
        }
    }
    print(&found);
    for file in found.files.iter().take(SHOWN) {
        eprintln!("  {}", escape(file));
    }
    if let Some(more) = found.files.len().checked_sub(SHOWN).filter(|more| *more > 0) {
        eprintln!("  ... AND {more} MORE FILES THAT ARE NOT SHOWN");
    }
    person::ask("Read the change itself (git diff --staged). Allow exactly this change once?")?;
    // The files may have changed while the question was open.
    if review(&root, &home, &options)?.digest != found.digest {
        return Err(io::Error::other("the change is different now. Run grant again"));
    }
    store::add(&state::folder(&home, &root), &found.digest, store::now())?;
    println!("granted for {} minutes, once", store::SECONDS / 60);
    Ok(0)
}

fn run(args: &[&str]) -> io::Result<u8> {
    match args {
        ["check", rest @ ..] => check(rest),
        ["gate"] => gate(),
        ["grant"] => grant(),
        ["rules"] => {
            for rule in rules::ALL {
                println!("{:6} {:20} {}", rule.level.word(), rule.id, rule.fix);
            }
            Ok(0)
        }
        ["setup", rest @ ..] => setup::run(rest),
        ["hook", client, when] => hook::run(client, when),
        [] | ["--help" | "-h" | "help"] => {
            println!("{HELP}");
            Ok(0)
        }
        _ => Err(io::Error::other("unknown command. See vector2 guard --help")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("error: {}", escape(&error.to_string()));
            ExitCode::FAILURE
        }
    }
}
