//! `[[commands]]` of a module.toml: words that `vector2 NAME` runs in the app. A
//! module says which of its services runs a word, which option names the entry,
//! whether the word runs for each entry, and which words the engine itself runs
//! before `vector2 dev` or `vector2 run` serve.
//!
//! The service answers `[exit, text]`. For the engine `0` is done, `4` is "go on,
//! with the warning in the text", `3` is "waits for the developer, nothing was
//! changed", and anything else is a failure.

use crate::error::LoadError;

/// Words the engine takes itself. A module cannot use one. `args.rs` of `v2-cli`
/// reads the same words: keep the two lists equal.
pub const RESERVED: &[&str] = &[
    "_child", "advise", "audit", "call", "check", "config", "dev", "doctor", "explain", "help", "info", "install", "join",
    "list", "new", "remove", "report", "run", "secrets", "split", "update",
];

/// Keys that a `[[commands]]` table may have. Any other key is refused.
const KEYS: &[&str] = &[
    "name", "about", "service", "entry", "dev", "needs", "words", "each", "one", "preview", "start",
    "start_migrate", "serve",
];

/// One command of a module, as its module.toml says it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandSpec {
    /// The word on the command line, for example `db`.
    pub name: String,
    pub about: String,
    /// The service that runs the word, for example `db.command/1`. A service of `gives`.
    pub service: String,
    /// The option that names the entry (`--database`), or None.
    pub entry: Option<String>,
    /// The words that `vector2 dev` runs before each start. Empty: none.
    pub dev: Vec<String>,
    /// What the word needs, as the message says it: `a database module`. None: the
    /// message says `a module that gives it`.
    pub needs: Option<String>,
    /// Put before the words that the user typed, when the engine sends them.
    pub words: Vec<String>,
    /// `each = true`: without the entry option, the word runs once for each entry
    /// that the module owns, in the order of vector.toml.
    pub each: bool,
    /// Options that belong to one entry: refused when the word runs for several.
    pub one: Vec<String>,
    /// The words that only look. After an entry that waits (`3`), the entries not
    /// reached yet are asked with these, so the text shows what each one needs.
    pub preview: Vec<String>,
    /// Run for each entry before `vector2 run` serves, in flavors other than `dev`.
    pub start: Vec<String>,
    /// The same for `vector2 run --migrate`, in every flavor.
    pub start_migrate: Vec<String>,
    /// First words for which the app opens with providers, start hooks, `prepare`,
    /// `ready` and work, without a web port, until the command answers or a signal
    /// comes. Other words run as usual.
    pub serve: Vec<String>,
    /// `serve = "routes"`: every word needs only the routes of the app. Only this
    /// module is opened: no providers, no start hooks, no database.
    pub routes: bool,
}

/// Reads the `[[commands]]` tables of a module.toml. `gives` are its services.
///
/// # Errors
/// A table has a wrong key or value, a word that is reserved or repeated, or a
/// service that the module does not give.
pub fn parse(root: &toml::Table, gives: &[String], place: &str) -> Result<Vec<CommandSpec>, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let Some(value) = root.get("commands") else {
        return Ok(Vec::new());
    };
    let tables = value
        .as_array()
        .ok_or_else(|| fail("commands must be [[commands]] tables".into()))?;
    let mut found: Vec<CommandSpec> = Vec::new();
    for item in tables {
        let table = item
            .as_table()
            .ok_or_else(|| fail("each [[commands]] must be a table".into()))?;
        if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
            return Err(fail(format!("[[commands]] has the key {key}, which is not one of {}", KEYS.join(", "))));
        }
        let text = |key: &str| -> Result<Option<String>, LoadError> {
            match table.get(key) {
                None => Ok(None),
                Some(value) => value
                    .as_str()
                    .map(|text| Some(text.to_owned()))
                    .ok_or_else(|| fail(format!("commands {key} must be a text"))),
            }
        };
        let name = text("name")?.ok_or_else(|| fail("a [[commands]] table has no name".into()))?;
        let word_ok = name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !word_ok {
            return Err(fail(format!("the command {name} must be lowercase letters, digits or -, starting with a letter")));
        }
        if RESERVED.contains(&name.as_str()) {
            return Err(fail(format!("the command {name} is a word of the engine. Rename it.")));
        }
        if found.iter().any(|seen| seen.name == name) {
            return Err(fail(format!("the command {name} is listed twice. Keep one.")));
        }
        let about = text("about")?.unwrap_or_default();
        if about.trim().is_empty() || about.contains('\n') {
            return Err(fail(format!("the command {name} needs a one-line about")));
        }
        let service = text("service")?.ok_or_else(|| fail(format!("the command {name} has no service")))?;
        if !gives.contains(&service) {
            return Err(fail(format!("the command {name} uses {service}, which the module does not give. Add it to gives.")));
        }
        let entry = match text("entry")? {
            None => None,
            Some(option) => {
                let well_formed = option.len() > 2 && option.starts_with("--") && !option.contains(['=', ' ']);
                if !well_formed {
                    return Err(fail(format!("entry {option} must be an option such as --database")));
                }
                Some(option)
            }
        };
        let list = |key: &str| -> Result<Vec<String>, LoadError> {
            match table.get(key) {
                None => Ok(Vec::new()),
                Some(value) => value
                    .as_array()
                    .and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect())
                    .ok_or_else(|| fail(format!("commands {key} of {name} must be a list of texts"))),
            }
        };
        let each = match table.get("each") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| fail(format!("commands each of {name} must be true or false")))?,
        };
        if each && entry.is_none() {
            return Err(fail(format!("the command {name} has each = true, so it needs entry, such as --database")));
        }
        let one = list("one")?;
        if let Some(option) = one.iter().find(|option| !option.starts_with("--")) {
            return Err(fail(format!("commands one of {name} holds {option}, which is not an option")));
        }
        let routes = table.get("serve").and_then(toml::Value::as_str) == Some("routes");
        if routes && entry.is_some() {
            return Err(fail(format!("the command {name} has serve = \"routes\" and entry. The routes belong to no entry: remove one.")));
        }
        let serve = if routes { Vec::new() } else { list("serve")? };
        if !routes && table.contains_key("serve") {
            if serve.is_empty() {
                return Err(fail(format!("commands serve of {name} is empty. Name the words, or remove serve.")));
            }
            if serve.iter().any(|word| word.is_empty()) {
                return Err(fail(format!("commands serve of {name} holds an empty word")));
            }
            if let Some(twice) = serve.iter().enumerate().find(|(at, word)| serve[..*at].contains(word)) {
                return Err(fail(format!("commands serve of {name} holds {} twice. Keep one.", twice.1)));
            }
            if each {
                return Err(fail(format!("the command {name} has each = true and serve. A served word runs for one entry.")));
            }
        }
        found.push(CommandSpec {
            serve,
            routes,
            dev: list("dev")?,
            words: list("words")?,
            preview: list("preview")?,
            start: list("start")?,
            start_migrate: list("start_migrate")?,
            needs: text("needs")?,
            each,
            one,
            name,
            about,
            service,
            entry,
        });
    }
    Ok(found)
}

/// Checks the words of the modules in use. Several modules may give one word when
/// they give the same service with the same entry option (such as `db` for every
/// SQL module): the entry then picks the module. `found` holds the module name and
/// the command of each.
///
/// # Errors
/// Two modules give one word with another service or another entry option.
pub fn check_clashes(found: &[(&str, &CommandSpec)]) -> Result<(), String> {
    for (at, (module, command)) in found.iter().enumerate() {
        let Some((first_module, first)) = found[..at]
            .iter()
            .find(|(_, seen)| seen.name == command.name)
        else {
            continue;
        };
        let alike = first.service == command.service
            && first.entry == command.entry
            && first.each == command.each
            && first.one == command.one
            && first.serve == command.serve
            && first.routes == command.routes;
        if !alike {
            return Err(format!(
                "the command {} is given by {first_module} and {module} with another service or entry option. Remove one of the modules from use.",
                command.name
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_clashes, parse};

    fn read(text: &str) -> Result<Vec<super::CommandSpec>, crate::error::LoadError> {
        let table: toml::Table = text.parse().expect("toml");
        parse(&table, &["db.command/1".to_string()], "module.toml")
    }

    #[test]
    fn a_command_reads_its_service_entry_and_dev_words() {
        let text = "[[commands]]\nname = \"db\"\nabout = \"Schema\"\nservice = \"db.command/1\"\nentry = \"--database\"\ndev = [\"dev\"]\n";
        let found = read(text).expect("valid");
        assert_eq!(found[0].name, "db");
        assert_eq!(found[0].entry.as_deref(), Some("--database"));
        assert_eq!(found[0].dev, ["dev"]);
    }

    #[test]
    fn reserved_words_missing_services_and_bad_keys_are_refused() {
        let base = |name: &str, service: &str, extra: &str| {
            format!("[[commands]]\nname = \"{name}\"\nabout = \"x\"\nservice = \"{service}\"\n{extra}")
        };
        for word in ["dev", "config", "report"] {
            assert!(read(&base(word, "db.command/1", "")).is_err(), "{word} is a reserved word");
        }
        assert!(read(&base("db", "db.other/1", "")).is_err(), "a service that is not given");
        assert!(read(&base("db", "db.command/1", "color = 1\n")).is_err(), "an unknown key");
        assert!(read(&base("db", "db.command/1", "entry = \"database\"\n")).is_err(), "an entry without --");
        let twice = format!("{}\n{}", base("db", "db.command/1", ""), base("db", "db.command/1", ""));
        assert!(read(&twice).is_err(), "listed twice");
    }

    #[test]
    fn a_word_for_each_entry_reads_its_words_and_needs_an_entry() {
        let text = "[[commands]]\nname = \"migrate\"\nabout = \"x\"\nservice = \"db.command/1\"\nentry = \"--database\"\nwords = [\"migrate\"]\neach = true\none = [\"--approve\"]\npreview = [\"migrate\", \"--plan\"]\nstart = [\"start\"]\nstart_migrate = [\"start\", \"--migrate\"]\n";
        let found = read(text).expect("valid").remove(0);
        assert!(found.each);
        assert_eq!((found.words.len(), found.one.len(), found.preview.len()), (1, 1, 2));
        assert_eq!(found.start_migrate, ["start", "--migrate"]);
        let alone = "[[commands]]\nname = \"migrate\"\nabout = \"x\"\nservice = \"db.command/1\"\neach = true\n";
        assert!(read(alone).is_err(), "each without entry");
    }

    #[test]
    fn serve_lists_first_words_and_refuses_empty_and_double_ones() {
        let base = |serve: &str| format!("[[commands]]\nname = \"db\"\nabout = \"x\"\nservice = \"db.command/1\"\n{serve}\n");
        let found = read(&base("serve = [\"run\", \"listen\"]")).expect("valid").remove(0);
        assert_eq!(found.serve, ["run", "listen"]);
        assert!(read(&base("")).expect("valid")[0].serve.is_empty());
        for wrong in ["serve = []", "serve = [\"\"]", "serve = [\"run\", \"run\"]", "serve = \"run\""] {
            assert!(read(&base(wrong)).is_err(), "{wrong}");
        }
        let each = "entry = \"--database\"\neach = true\nserve = [\"run\"]";
        assert!(read(&base(each)).is_err(), "serve with each");
    }

    #[test]
    fn modules_share_a_word_only_with_one_service_and_entry() {
        let text = "[[commands]]\nname = \"db\"\nabout = \"x\"\nservice = \"db.command/1\"\n";
        let one = read(text).expect("valid").remove(0);
        let two = one.clone();
        assert!(check_clashes(&[("postgres", &one), ("mysql", &two)]).is_ok(), "same service and entry");
        let mut other = one.clone();
        other.service = "x.command/1".into();
        assert!(check_clashes(&[("postgres", &one), ("mysql", &other)]).is_err());
        assert!(check_clashes(&[("postgres", &one)]).is_ok());
    }
}
