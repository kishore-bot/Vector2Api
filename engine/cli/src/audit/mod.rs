//! `vector2 audit`: known faults in the packages of the project. It runs only
//! when the developer runs it, never in a served app. Exit code 0: asked about
//! everything from the public index, nothing known. 1: a fault. 2: could not check.

mod one_id;
mod osv;
mod packages;
mod saved;
#[cfg(test)]
mod tests;

use std::io::Write;

use crate::args_checks::Audit;
use osv::{Faults, Server};
use packages::Project;

const CLEAN: i32 = 0;
const FAULTS: i32 = 1;
const COULD_NOT: i32 = 2;

/// Runs the audit, prints it and gives the exit code.
#[must_use]
pub fn audit(asked: &Audit) -> i32 {
    run(asked, Server::public, &mut std::io::stdout().lock())
}

fn run(asked: &Audit, server: impl FnOnce() -> Result<Server, String>, out: &mut dyn Write) -> i32 {
    match check(asked, server, out) {
        Ok(code) => code,
        Err(message) => {
            let _ = out.flush();
            eprintln!("error: could not check: {message}");
            COULD_NOT
        }
    }
}

fn check(asked: &Audit, server: impl FnOnce() -> Result<Server, String>, out: &mut dyn Write) -> Result<i32, String> {
    let source = &asked.target.source;
    if source != "app.py" && source.ends_with(".py") && !std::path::Path::new(source).is_file() {
        return Err(format!("no such file: {source}"));
    }
    let folder = asked.target.folder();
    let project = packages::read(&folder)?;
    let say = |out: &mut dyn Write, line: String| read_or_gone(writeln!(out, "{line}"));
    if !project.private.is_empty() {
        let names: Vec<&str> = project.private.iter().map(String::as_str).collect();
        say(out, format!("NOT checked, not from the public index: {}", names.join(", ")))?;
    }
    for line in &project.unclear {
        say(out, format!("NOT checked: {line}"))?;
    }
    if project.public.is_empty() {
        return Err(format!("no package of the public index with an exact version in {}", project.from));
    }
    let count = project.public.len();
    let (faults, missing) = match &asked.offline {
        Some(file) => {
            say(out, format!("Reading the saved answer {}. Nothing is sent; it may be old.", file.display()))?;
            held(&project, saved::load(file)?)
        }
        None => {
            say(out, format!(
                "Sending the names and versions of {count} packages from {} to api.osv.dev over TLS. Nothing else is sent.",
                project.from
            ))?;
            read_or_gone(out.flush())?;
            let faults = osv::ask(&server()?, &project.public)?;
            if let Some(file) = &asked.save {
                saved::save(file, &faults)?;
                say(out, format!("The answer is in {}.", file.display()))?;
            }
            (faults, Vec::new())
        }
    };
    let mut found = 0;
    for ((name, version), ids) in &faults {
        for id in ids {
            found += 1;
            say(out, format!("fault  {name} {version}  {id}  https://osv.dev/vulnerability/{id}"))?;
        }
    }
    for (name, version) in &missing {
        say(out, format!("NOT checked: {name} {version} is not in the saved answer"))?;
    }
    let checked = count - missing.len();
    let not = project.private.len() + project.unclear.len() + missing.len();
    say(out, format!("{checked} packages checked, {not} not checked, {found} known faults"))?;
    Ok(if found > 0 {
        FAULTS
    } else if !missing.is_empty() || !project.unclear.is_empty() {
        eprintln!("error: could not check all of it: see the lines NOT checked");
        COULD_NOT
    } else {
        CLEAN
    })
}

/// A reader that is gone does not stop the check: the exit code still says what
/// was found.
fn read_or_gone(written: std::io::Result<()>) -> Result<(), String> {
    match written {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(error.to_string()),
        _ => Ok(()),
    }
}

/// What the saved answer says of the packages of now, and those it does not hold.
fn held(project: &Project, mut saved: Faults) -> (Faults, Vec<packages::Package>) {
    let mut found = Faults::new();
    let mut missing = Vec::new();
    for package in &project.public {
        match saved.remove(package) {
            Some(ids) => {
                found.insert(package.clone(), ids);
            }
            None => missing.push(package.clone()),
        }
    }
    (found, missing)
}
