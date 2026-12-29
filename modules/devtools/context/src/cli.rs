//! The local operator's decision command.

use std::path::Path;
use std::process::ExitCode;

use v2_devtools_core::{escape, git};

use crate::decisions::{self, Draft};

const USAGE: &str = "\
vector2 decision add TITLE --why TEXT [--about NAME] [--kind decision|lesson] [--replaces ID]
vector2 decision list
vector2 decision confirm ID";

pub fn decision_main() -> ExitCode {
    let words: Result<Vec<_>, _> = std::env::args_os().skip(1).map(|word| word.into_string()).collect();
    let Ok(words) = words else {
        eprintln!("error: decision arguments must be UTF-8 text");
        return ExitCode::from(2);
    };
    if words.is_empty() || matches!(words.as_slice(), [arg] if arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let result = std::env::current_dir().and_then(|dir| git::root(&dir)).map_err(|error| error.to_string())
        .and_then(|root| run(&root, &words));
    match result {
        Ok((output, stale)) => {
            println!("{output}");
            ExitCode::from(u8::from(stale))
        }
        Err(error) => {
            eprintln!("error: {}", escape(&error));
            ExitCode::FAILURE
        }
    }
}

fn run(root: &Path, words: &[String]) -> Result<(String, bool), String> {
    match words {
        [step] if step == "list" => decisions::list(root, "", true).map(|list| (list.text, list.stale_or_broken)),
        [step, id] if step == "confirm" => decisions::confirm(root, id).map(|name| (name, false)),
        [step, title, rest @ ..] if step == "add" => {
            decisions::write(root, arguments(title, rest)?.draft()?).map(|path| (path, false))
        }
        _ => Err(USAGE.to_owned()),
    }
}

struct Add<'a> {
    title: &'a str,
    why: Option<&'a str>,
    kind: Option<&'a str>,
    replaces: Option<&'a str>,
    about: Vec<String>,
}

impl Add<'_> {
    fn draft(&self) -> Result<Draft<'_>, String> {
        Ok(Draft {
            title: self.title,
            why: self.why.ok_or("add --why TEXT to explain the decision")?,
            kind: self.kind.unwrap_or("decision"),
            about: &self.about,
            replaces: self.replaces,
        })
    }
}

fn arguments<'a>(title: &'a str, words: &'a [String]) -> Result<Add<'a>, String> {
    let mut add = Add { title, why: None, kind: None, replaces: None, about: Vec::new() };
    let (pairs, remainder) = words.as_chunks::<2>();
    for pair in pairs {
        let value = pair[1].as_str();
        match pair[0].as_str() {
            "--why" if add.why.is_none() => add.why = Some(value),
            "--kind" if add.kind.is_none() => add.kind = Some(value),
            "--replaces" if add.replaces.is_none() => add.replaces = Some(value),
            "--about" if add.about.len() < 20 => add.about.push(value.to_owned()),
            _ => return Err("give --why, --kind, --replaces once each and --about up to 20 times".into()),
        }
    }
    if !remainder.is_empty() {
        return Err("each decision option needs a value".into());
    }
    Ok(add)
}
