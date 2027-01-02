//! Reads the words after `install`, `update`, `remove`, `list`, `info` and
//! `secrets`.

use std::path::PathBuf;

use v2_config::FLAVORS;
use v2_config::vault_cli::Action;

use crate::modules::Job;
use crate::texts;

/// `install NAME... [--from FOLDER]`, `update [VERSION] [--from FOLDER]`, `remove NAME...`, `list`, `info NAME`.
pub fn parse_modules(word: &str, rest: &[String]) -> Result<Job, String> {
    let mut names = Vec::new();
    let mut from: Option<PathBuf> = None;
    let mut modules_only = false;
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        if !arg.starts_with('-') {
            names.push(arg.clone());
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        // Not in the help: the engine that `update` has installed gets it.
        if word == "update" && arg == "--modules-only" {
            modules_only = true;
            continue;
        }
        if !["install", "update"].contains(&word) || flag != "--from" {
            return Err(texts::unknown_option(flag, word));
        }
        let value = match inline {
            Some(value) => value,
            None => words.next().cloned().ok_or_else(|| texts::needs_value(flag))?,
        };
        if value.is_empty() {
            return Err(texts::needs_value(flag));
        }
        from = Some(PathBuf::from(value));
    }
    match word {
        "install" => Ok(Job::Install { names, from }),
        "update" if names.len() > 1 || (modules_only && !names.is_empty()) => {
            Err("update takes one VERSION, for example: vector2 update 2.0.0b4. It updates all modules with the engine".into())
        }
        "update" => Ok(Job::Update { version: names.pop(), from, modules_only }),
        "remove" => Ok(Job::Remove { names }),
        "list" if names.is_empty() => Ok(Job::List),
        "info" if names.len() == 1 => Ok(Job::Info {
            name: names.remove(0),
        }),
        "info" => Err("info takes one module name, for example: vector2 info csv".into()),
        _ => Err(texts::unknown_option(&names.join(" "), word)),
    }
}

/// `secrets init|set|list|remove|rotate|retire|services [NAME] [--flavor F]`. The
/// default flavor is dev.
pub fn parse_secrets(rest: &[String]) -> Result<Action, String> {
    let Some((action, rest)) = rest.split_first() else {
        return Err("name a secrets action: init, set, list, remove, rotate, retire or services. Example: vector2 secrets set mail.password --flavor dev".into());
    };
    let mut name = None;
    let mut flavor = "dev".to_string();
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        if let Some(value) = arg.strip_prefix("--flavor=") {
            flavor = value.to_string();
        } else if arg == "--flavor" {
            flavor = words.next().cloned().ok_or_else(|| texts::needs_value("--flavor"))?;
        } else if arg.starts_with('-') {
            return Err(texts::unknown_option(arg, "secrets"));
        } else if name.replace(arg.clone()).is_some() {
            return Err(format!("only one NAME is allowed, not {arg}"));
        }
    }
    if !FLAVORS.contains(&flavor.as_str()) {
        return Err(texts::bad_flavor(&flavor));
    }
    match (action.as_str(), name) {
        ("init", None) => Ok(Action::Init { flavor }),
        ("set", Some(name)) => Ok(Action::Set { name, flavor }),
        ("remove", Some(name)) => Ok(Action::Remove { name, flavor }),
        ("list", None) => Ok(Action::List { flavor }),
        ("services", None) => Ok(Action::Services { flavor }),
        ("rotate", None) => Ok(Action::Rotate { flavor }),
        ("retire", None) => Ok(Action::Retire { flavor }),
        ("set" | "remove", None) => Err(format!("secrets {action} needs a NAME, for example: vector2 secrets {action} mail.password")),
        ("list" | "init" | "rotate" | "retire", Some(_)) => Err(format!("secrets {action} takes no NAME")),
        _ => Err(format!("unknown secrets action {action}. Use init, set, list, remove, rotate, retire or services")),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_modules, parse_secrets};
    use crate::modules::Job;
    use v2_config::vault_cli::Action;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn install_reads_names_and_from() {
        let job = parse_modules("install", &words("csv grpc --from=wheels")).unwrap();
        assert_eq!(
            job,
            Job::Install {
                names: vec!["csv".into(), "grpc".into()],
                from: Some("wheels".into()),
            }
        );
        assert!(parse_modules("install", &words("csv --from")).is_err());
        assert!(parse_modules("remove", &words("csv --from x")).is_err());
    }

    #[test]
    fn update_reads_one_version_and_from() {
        let update = |version: Option<&str>, from: Option<&str>, modules_only| {
            Ok(Job::Update { version: version.map(Into::into), from: from.map(Into::into), modules_only })
        };
        assert_eq!(parse_modules("update", &[]), update(None, None, false));
        assert_eq!(parse_modules("update", &words("2.0.0b4 --from wheels")), update(Some("2.0.0b4"), Some("wheels"), false));
        assert_eq!(parse_modules("update", &words("--modules-only --from=x")), update(None, Some("x"), true));
        for wrong in ["2.0.0b4 2.0.0b5", "2.0.0b4 --modules-only", "--from", "--all"] {
            assert!(parse_modules("update", &words(wrong)).is_err(), "{wrong}");
        }
        assert!(parse_modules("install", &words("csv --modules-only")).is_err());
    }

    #[test]
    fn info_takes_one_name() {
        assert!(parse_modules("info", &words("csv")).is_ok());
        assert!(parse_modules("info", &words("")).is_err());
        assert!(parse_modules("list", &words("csv")).is_err());
    }

    #[test]
    fn secrets_actions_and_default_flavor() {
        assert_eq!(
            parse_secrets(&words("set mail.password")).unwrap(),
            Action::Set {
                name: "mail.password".into(),
                flavor: "dev".into(),
            }
        );
        assert_eq!(
            parse_secrets(&words("list --flavor uat")).unwrap(),
            Action::List { flavor: "uat".into() }
        );
        assert_eq!(parse_secrets(&words("init")).unwrap(), Action::Init { flavor: "dev".into() });
        assert_eq!(parse_secrets(&words("init --flavor=uat")).unwrap(), Action::Init { flavor: "uat".into() });
        assert!(parse_secrets(&words("init mail.password")).is_err());
        assert_eq!(parse_secrets(&words("rotate --flavor release")).unwrap(), Action::Rotate { flavor: "release".into() });
        assert_eq!(parse_secrets(&words("retire")).unwrap(), Action::Retire { flavor: "dev".into() });
        assert!(parse_secrets(&words("rotate mail.password")).is_err());
        assert!(parse_secrets(&words("set")).is_err());
        assert!(parse_secrets(&words("list mail.password")).is_err());
        assert!(parse_secrets(&words("set a --flavor prod")).is_err());
        assert!(parse_secrets(&words("open a")).is_err());
    }
}
