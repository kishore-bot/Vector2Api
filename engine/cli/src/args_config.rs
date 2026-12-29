//! Reads the words after `config`.

use v2_config::FLAVORS;
use v2_config::shown::ConfigAction;

use crate::texts;

const EXAMPLE: &str = "Use show, explain SECTION.KEY, diff FLAVOR FLAVOR or check. Example: vector2 config show --flavor uat";

/// `config show|explain|diff|check`. The default flavor is dev; `check` without
/// one looks at every flavor that the files name.
pub fn parse_config(rest: &[String]) -> Result<ConfigAction, String> {
    let Some((action, rest)) = rest.split_first() else {
        return Err(format!("name a config action. {EXAMPLE}"));
    };
    let mut words = Vec::new();
    let mut flavor = None;
    let mut json = false;
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        if let Some(value) = arg.strip_prefix("--flavor=") {
            flavor = Some(value.to_string());
        } else if arg == "--flavor" {
            flavor = Some(rest.next().cloned().ok_or_else(|| texts::needs_value("--flavor"))?);
        } else if arg == "--json" && action == "check" {
            json = true;
        } else if arg.starts_with('-') {
            return Err(texts::unknown_option(arg, &format!("config {action}")));
        } else {
            words.push(arg.clone());
        }
    }
    let flavors = flavor.iter().chain(words.iter().filter(|_| action == "diff"));
    if let Some(wrong) = flavors.into_iter().find(|name| !FLAVORS.contains(&name.as_str())) {
        return Err(texts::bad_flavor(wrong));
    }
    let dev = || "dev".to_string();
    match (action.as_str(), words.as_slice()) {
        ("show", []) => Ok(ConfigAction::Show { flavor: flavor.unwrap_or_else(dev) }),
        ("explain", [key]) => Ok(ConfigAction::Explain { key: key.clone(), flavor: flavor.unwrap_or_else(dev) }),
        ("diff", [first, second]) if flavor.is_none() => {
            Ok(ConfigAction::Diff { first: first.clone(), second: second.clone() })
        }
        ("check", []) => Ok(ConfigAction::Check { flavor, json }),
        ("diff", _) => Err("config diff takes two flavors, for example: vector2 config diff dev release".into()),
        ("explain", _) => Err("config explain takes one SECTION.KEY, for example: vector2 config explain server.port".into()),
        ("show" | "check", [extra, ..]) => Err(format!("config {action} takes no {extra}. {EXAMPLE}")),
        _ => Err(format!("unknown config action {action}. {EXAMPLE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_config;
    use v2_config::shown::ConfigAction;

    fn parse(text: &str) -> Result<ConfigAction, String> {
        parse_config(&text.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn each_action_and_its_flags() {
        assert_eq!(parse("show"), Ok(ConfigAction::Show { flavor: "dev".into() }));
        assert_eq!(parse("show --flavor=uat"), Ok(ConfigAction::Show { flavor: "uat".into() }));
        let explain = ConfigAction::Explain { key: "server.port".into(), flavor: "release".into() };
        assert_eq!(parse("explain server.port --flavor release"), Ok(explain));
        let diff = ConfigAction::Diff { first: "dev".into(), second: "uat".into() };
        assert_eq!(parse("diff dev uat"), Ok(diff));
        assert_eq!(parse("check"), Ok(ConfigAction::Check { flavor: None, json: false }));
        let check = ConfigAction::Check { flavor: Some("uat".into()), json: true };
        assert_eq!(parse("check --json --flavor uat"), Ok(check));
    }

    #[test]
    fn wrong_words_say_what_to_write() {
        for (words, part) in [
            ("", "name a config action"),
            ("print", "unknown config action print"),
            ("explain", "one SECTION.KEY"),
            ("diff dev", "two flavors"),
            ("diff dev prod", "dev, uat or release"),
            ("show --flavor prod", "dev, uat or release"),
            ("show --flavor", "needs a value"),
            ("show --json", "unknown option --json for config show"),
            ("check all", "takes no all"),
        ] {
            let message = parse(words).unwrap_err();
            assert!(message.contains(part), "{words}: {message}");
        }
    }
}
