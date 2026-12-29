//! Reads the words after `new`, `split` and `join`.

use std::path::PathBuf;

use crate::scaffold::Shape;
use crate::target::Target;
use crate::texts;

/// `new NAME [--shape S] [--from FOLDER] [--no-install] [--no-container]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApp {
    pub name: String,
    pub shape: Shape,
    /// The folder with the wheels. The index is not asked then.
    pub from: Option<PathBuf>,
    pub no_install: bool,
    /// No `Containerfile` and no `.dockerignore`.
    pub no_container: bool,
}

/// `new feature NAME [FIELD:TYPE...] [--small] [--service SERVICE] [--app FILE]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFeature {
    pub name: String,
    /// `name:type` words. None: the feature has a `title`.
    pub fields: Vec<String>,
    /// Only `unit.py` and `service.py`.
    pub small: bool,
    /// The service of a split app that gets the feature.
    pub service: Option<String>,
    pub target: Target,
}

/// `split NAME` and `join NAME [--into SERVICE]`, with `--dry-run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reshape {
    pub name: String,
    pub join: bool,
    pub into: Option<String>,
    pub dry_run: bool,
    pub target: Target,
}

#[derive(Default)]
struct Found {
    words: Vec<String>,
    flags: Vec<&'static str>,
    values: Vec<(&'static str, String)>,
}

impl Found {
    fn take(&mut self, name: &str) -> Option<String> {
        let at = self.values.iter().position(|(one, _)| *one == name)?;
        Some(self.values.remove(at).1)
    }
}

/// `flags` stand alone; each of `valued` needs a value, once.
fn read(
    command: &str,
    rest: &[String],
    flags: &[&'static str],
    valued: &[&'static str],
) -> Result<Found, String> {
    let mut found = Found::default();
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        if !arg.starts_with('-') {
            found.words.push(arg.clone());
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        if let Some(flag) = flags.iter().find(|flag| **flag == name) {
            if inline.is_some() {
                return Err(format!("{name} takes no value. Write {name}"));
            }
            found.flags.push(flag);
            continue;
        }
        let Some(option) = valued.iter().find(|option| **option == name) else {
            return Err(texts::unknown_option(name, command));
        };
        let value = match inline {
            Some(value) => value,
            None => words.next().cloned().ok_or_else(|| texts::needs_value(name))?,
        };
        if value.is_empty() {
            return Err(texts::needs_value(name));
        }
        if found.values.iter().any(|(one, _)| one == option) {
            return Err(format!("{name} is given twice. Give it once"));
        }
        found.values.push((option, value));
    }
    Ok(found)
}

fn one_name(words: &[String], usage: &str) -> Result<String, String> {
    match words {
        [name] => Ok(name.clone()),
        _ => Err(format!("give one name: {usage}")),
    }
}

fn target(text: Option<String>) -> Target {
    Target::parse(text.as_deref().unwrap_or("app.py"))
}

/// The words after `new`.
pub(crate) fn parse_new(rest: &[String]) -> Result<crate::Command, String> {
    if rest.first().is_some_and(|word| word == "feature") {
        let mut found = read("new feature", &rest[1..], &["--small"], &["--service", "--app"])?;
        let usage = "vector2 new feature orders title:str price:Decimal";
        let [name, fields @ ..] = found.words.as_slice() else {
            return Err(format!("give the name of the feature: {usage}"));
        };
        if let Some(word) = fields.iter().find(|word| !word.contains(':')) {
            return Err(format!("{word:?} is no field. Write it as name:type: {usage}"));
        }
        let small = found.flags.contains(&"--small");
        if small && !fields.is_empty() {
            return Err("--small has no table and no classes for fields. Leave one of them out".into());
        }
        return Ok(crate::Command::NewFeature(NewFeature {
            name: name.clone(),
            fields: fields.to_vec(),
            small,
            service: found.take("--service"),
            target: target(found.take("--app")),
        }));
    }
    if rest.first().is_some_and(|word| word == "container") {
        let mut found = read("new container", &rest[1..], &[], &["--app"])?;
        if !found.words.is_empty() {
            return Err("write vector2 new container, with no name".into());
        }
        return Ok(crate::Command::NewContainer(target(found.take("--app"))));
    }
    let flags = ["--no-install", "--no-container"];
    let mut found = read("new", rest, &flags, &["--shape", "--from"])?;
    let shape = match found.take("--shape") {
        None => Shape::Modular,
        Some(word) => Shape::parse(&word)
            .ok_or_else(|| format!("--shape must be monolith, modular or services, not {word:?}"))?,
    };
    Ok(crate::Command::New(NewApp {
        name: one_name(&found.words, "vector2 new shop")?,
        shape,
        from: found.take("--from").map(PathBuf::from),
        no_install: found.flags.contains(&"--no-install"),
        no_container: found.flags.contains(&"--no-container"),
    }))
}

/// The words after `split` or `join`.
pub(crate) fn parse_reshape(command: &str, rest: &[String]) -> Result<Reshape, String> {
    let join = command == "join";
    let valued: &[&'static str] = if join { &["--into", "--app"] } else { &["--app"] };
    let mut found = read(command, rest, &["--dry-run"], valued)?;
    Ok(Reshape {
        name: one_name(&found.words, &format!("vector2 {command} orders"))?,
        join,
        into: found.take("--into"),
        dry_run: found.flags.contains(&"--dry-run"),
        target: target(found.take("--app")),
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_new, parse_reshape};
    use crate::Command;
    use crate::scaffold::Shape;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn new_reads_an_app_or_a_feature() {
        let Ok(Command::New(app)) = parse_new(&words("shop --shape=services --no-install")) else {
            panic!("not new")
        };
        assert_eq!((app.name.as_str(), app.shape, app.no_install), ("shop", Shape::Services, true));
        let Ok(Command::New(plain)) = parse_new(&words("shop --from dist")) else {
            panic!("not new")
        };
        assert_eq!(plain.shape, Shape::Modular);
        let Ok(Command::NewFeature(feature)) = parse_new(&words("feature orders --service a"))
        else {
            panic!("not a feature")
        };
        assert_eq!((feature.name.as_str(), feature.service.as_deref()), ("orders", Some("a")));
        let Ok(Command::NewFeature(with)) = parse_new(&words("feature a price:Decimal b:int|None"))
        else {
            panic!("not a feature")
        };
        assert_eq!(with.fields, ["price:Decimal", "b:int|None"]);
        let Ok(Command::NewFeature(small)) = parse_new(&words("feature a --small")) else {
            panic!("not a feature")
        };
        assert!(small.small && !with.small);
        assert!(parse_new(&words("feature a b:int --small")).is_err());
        assert!(parse_new(&words("feature")).is_err());
        assert!(parse_new(&words("feature a b")).is_err());
        assert!(parse_new(&words("")).is_err());
        assert!(parse_new(&words("a b")).is_err());
        assert!(parse_new(&words("a --shape micro")).is_err());
        assert!(parse_new(&words("a --from x --from y")).is_err());
        assert!(parse_new(&words("feature a --shape modular")).is_err());
    }

    #[test]
    fn new_reads_the_container_words() {
        let Ok(Command::New(app)) = parse_new(&words("shop --no-container")) else {
            panic!("not new")
        };
        assert!(app.no_container && !app.no_install);
        let Ok(Command::NewContainer(target)) = parse_new(&words("container --app a/main.py")) else {
            panic!("not a container")
        };
        assert_eq!(target.source, "a/main.py");
        assert!(matches!(parse_new(&words("container")), Ok(Command::NewContainer(_))));
        assert!(parse_new(&words("container shop")).is_err());
        assert!(parse_new(&words("container --no-install")).is_err());
    }

    #[test]
    fn split_has_no_into_and_join_has_it() {
        let join = parse_reshape("join", &words("orders --into main --dry-run")).expect("ok");
        assert!(join.join && join.dry_run);
        assert_eq!(join.into.as_deref(), Some("main"));
        assert!(parse_reshape("split", &words("orders --into main")).is_err());
        assert!(parse_reshape("split", &words("")).is_err());
    }
}
