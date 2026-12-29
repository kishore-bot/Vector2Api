//! Reads the words after `audit` and `doctor`.

use std::path::PathBuf;

use v2_config::FLAVORS;

use crate::target::Target;
use crate::texts;
use crate::trouble::Trouble;

/// `audit [--app FILE] [--offline FILE | --save FILE]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audit {
    pub target: Target,
    /// Judge with this saved answer. Nothing is sent.
    pub offline: Option<PathBuf>,
    /// Keep the answer for a later `--offline`.
    pub save: Option<PathBuf>,
}

/// `doctor [--app FILE] [--flavor F] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doctor {
    pub target: Target,
    pub flavor: String,
    pub json: bool,
}

#[derive(Default)]
struct Found {
    clear: bool,
    send: bool,
    app: Option<String>,
    flavor: Option<String>,
    offline: Option<String>,
    save: Option<String>,
    json: bool,
}

fn read(command: &str, rest: &[String]) -> Result<Found, String> {
    let mut found = Found::default();
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        if name == "--json" && command == "doctor" && inline.is_none() {
            found.json = true;
            continue;
        }
        if command == "report" && inline.is_none() && (name == "--clear" || name == "--send") {
            found.clear |= name == "--clear";
            found.send |= name == "--send";
            continue;
        }
        let slot = match name {
            "--app" => &mut found.app,
            "--flavor" if command != "audit" => &mut found.flavor,
            "--offline" if command == "audit" => &mut found.offline,
            "--save" if command != "doctor" => &mut found.save,
            _ => return Err(texts::unknown_option(name, command)),
        };
        let value = match inline {
            Some(value) => value,
            None => words.next().cloned().ok_or_else(|| texts::needs_value(name))?,
        };
        if value.is_empty() {
            return Err(texts::needs_value(name));
        }
        *slot = Some(value);
    }
    Ok(found)
}

fn target(text: Option<String>) -> Target {
    Target::parse(text.as_deref().unwrap_or("app.py"))
}

/// The words after `audit`.
///
/// # Errors
/// An unknown option, or `--offline` with `--save`.
pub fn parse_audit(rest: &[String]) -> Result<Audit, String> {
    let found = read("audit", rest)?;
    if found.offline.is_some() && found.save.is_some() {
        return Err("--offline reads a saved answer and --save writes one. Give only one".into());
    }
    Ok(Audit {
        target: target(found.app),
        offline: found.offline.map(PathBuf::from),
        save: found.save.map(PathBuf::from),
    })
}

/// The words after `report`.
///
/// # Errors
/// An unknown option or flavor, or two of `--save`, `--send` and `--clear`.
pub fn parse_report(rest: &[String]) -> Result<Trouble, String> {
    let found = read("report", rest)?;
    let flavor = found.flavor.unwrap_or_else(|| "dev".into());
    if !FLAVORS.contains(&flavor.as_str()) {
        return Err(texts::bad_flavor(&flavor));
    }
    if [found.clear, found.send, found.save.is_some()].iter().filter(|one| **one).count() > 1 {
        return Err("give only one of --save, --send and --clear".into());
    }
    Ok(Trouble { target: target(found.app), flavor, save: found.save.map(PathBuf::from), clear: found.clear, send: found.send })
}

/// The words after `doctor`.
///
/// # Errors
/// An unknown option or flavor.
pub fn parse_doctor(rest: &[String]) -> Result<Doctor, String> {
    let found = read("doctor", rest)?;
    let flavor = found.flavor.unwrap_or_else(|| "dev".into());
    if !FLAVORS.contains(&flavor.as_str()) {
        return Err(texts::bad_flavor(&flavor));
    }
    Ok(Doctor { target: target(found.app), flavor, json: found.json })
}

#[cfg(test)]
mod tests {
    use super::{parse_audit, parse_doctor};

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn audit_takes_a_saved_answer_in_or_out() {
        let audit = parse_audit(&words("--offline=a.json --app x/app.py")).expect("ok");
        assert_eq!(audit.offline.as_deref(), Some(std::path::Path::new("a.json")));
        assert!(parse_audit(&words("--save a --offline b")).is_err());
        assert!(parse_audit(&words("--offline")).is_err());
        assert!(parse_audit(&words("--json")).is_err());
        assert!(parse_audit(&words("app.py")).is_err());
    }

    #[test]
    fn doctor_takes_a_flavor_and_json() {
        let doctor = parse_doctor(&words("--json --flavor uat")).expect("ok");
        assert!(doctor.json && doctor.flavor == "uat");
        assert_eq!(parse_doctor(&[]).expect("ok").flavor, "dev");
        assert!(parse_doctor(&words("--flavor prod")).is_err());
        assert!(parse_doctor(&words("--save a")).is_err());
    }
}
