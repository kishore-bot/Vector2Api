//! Reads the arguments by hand. Every command has a few options, so a parser
//! library would cost more than this.

use v2_config::FLAVORS;

use crate::args_advise::{Advise, parse_advise};
use crate::args_checks::{Audit, Doctor, parse_audit, parse_doctor, parse_report};
use crate::trouble::Trouble;
use crate::args_config::parse_config;
use crate::args_modules::{parse_modules, parse_secrets};
use crate::args_new::{NewApp, NewFeature, Reshape, parse_new, parse_reshape};
use crate::debug::{self, Debug};
use crate::args_tools::{Call, Explain, parse_call, parse_explain};
use crate::modules::Job;
use crate::target::Target;
use crate::texts;
use v2_config::shown::ConfigAction;
use v2_config::vault_cli::Action;

const DEFAULT_TARGET: &str = "app.py";

/// `dev` and `run`: serve the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Serve {
    pub target: Target,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub flavor: String,
    /// `run --service NAME`: start only the features of `[services.NAME]`.
    pub service: Option<String>,
    /// `run --migrate`: apply the safe changes of the databases before serving.
    pub migrate: bool,
    /// `dev --full`: every change starts a fresh process.
    pub full: bool,
    /// `dev --debug`: a port for a debugger.
    pub debug: Option<Debug>,
}

/// `check`: import the app and look at its settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub target: Target,
    pub flavor: String,
    /// One line of JSON for editors and coding agents.
    pub json: bool,
    /// Print what needs what as a Mermaid graph, circles marked.
    pub graph: bool,
    /// Print what each library costs and which could wait.
    pub imports: bool,
}

/// `vector2 NAME [words] [--app FILE] [--flavor F]`: a word that the engine does not
/// take. A module in use may give it; the python side looks that up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    /// The words after the name, as typed. The entry option is still in them.
    pub words: Vec<String>,
    pub target: Target,
    pub flavor: String,
}

/// `_child`: the process that `dev` starts for one version of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub target: Target,
    pub host: Option<String>,
    pub debug: Option<Debug>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Run(Serve),
    Dev(Serve),
    Check(Check),
    /// What the app is made of.
    Explain(Explain),
    /// One request to a route of the app, in dev.
    Call(Call),
    /// Known faults in the packages of the project.
    Audit(Audit),
    /// Whether this computer can run the app.
    Doctor(Doctor),
    Child(Child),
    /// A process of `dev` that has imported ahead and forks the versions.
    Template(Child),
    /// A new app in a new folder.
    New(NewApp),
    /// A new feature in the app of this folder.
    NewFeature(NewFeature),
    /// The container file for the app of this folder.
    NewContainer(Target),
    /// `split` and `join`: another shape for one feature.
    Reshape(Reshape),
    /// `install`, `update`, `remove`, `list`, `info`: the modules of the app.
    Modules(Job),
    /// `report`: failures and speed, for the maker of the engine. Sends nothing.
    Trouble(Trouble),
    /// `secrets set|list|remove`: the vault of the app.
    Secrets(Action),
    /// `config show|explain|diff|check`: the settings and where they come from.
    Config(ConfigAction),
    /// A command of a module in use, or one that the catalog has.
    Named(Named),
    /// `advise`: the problems of `check`, and what a model says about them.
    Advise(Advise),
}

#[derive(Default)]
struct Options {
    target: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    flavor: Option<String>,
    service: Option<String>,
    migrate: bool,
    json: bool,
    graph: bool,
    imports: bool,
    full: bool,
    debug: Option<Debug>,
}

/// Reads `args` (without the program name). Returns the message to print when
/// they are wrong.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some((word, rest)) = args.split_first() else {
        return Ok(Command::Help);
    };
    let only = |command: Command| match rest.first() {
        None => Ok(command),
        Some(extra) => Err(texts::unknown_option(extra, word)),
    };
    match word.as_str() {
        "-h" | "--help" | "help" => only(Command::Help),
        "-V" | "--version" => only(Command::Version),
        "dev" => {
            let o = read(word, rest, &["--host", "--port", "--full", "--debug", "--debug-wait"])?;
            let flavor = "dev".to_string();
            Ok(Command::Dev(serve(o, flavor)))
        }
        "run" => {
            let o = read(word, rest, &["--host", "--port", "--flavor", "--migrate", "--service"])?;
            let flavor = o.flavor.clone().unwrap_or_else(|| "release".into());
            Ok(Command::Run(serve(o, flavor)))
        }
        "check" => {
            let o = read(word, rest, &["--flavor", "--json", "--graph", "--imports"])?;
            let flavor = o.flavor.clone().unwrap_or_else(|| "dev".into());
            Ok(Command::Check(Check {
                target: target_of(o.target),
                flavor,
                json: o.json,
                graph: o.graph,
                imports: o.imports,
            }))
        }
        "_child" | "_template" => {
            let o = read(word, rest, &["--host", "--debug", "--debug-wait"])?;
            let child = Child {
                target: target_of(o.target),
                host: o.host,
                debug: o.debug,
            };
            Ok(match word.as_str() {
                "_child" => Command::Child(child),
                _ => Command::Template(child),
            })
        }
        "install" | "remove" | "list" | "info" | "update" => Ok(Command::Modules(parse_modules(word, rest)?)),
        "secrets" => Ok(Command::Secrets(parse_secrets(rest)?)),
        "config" => Ok(Command::Config(parse_config(rest)?)),
        "new" => parse_new(rest),
        "split" | "join" => Ok(Command::Reshape(parse_reshape(word, rest)?)),
        "explain" => Ok(Command::Explain(parse_explain(rest)?)),
        "call" => Ok(Command::Call(parse_call(rest)?)),
        "advise" => Ok(Command::Advise(parse_advise(rest)?)),
        "audit" => Ok(Command::Audit(parse_audit(rest)?)),
        "doctor" => Ok(Command::Doctor(parse_doctor(rest)?)),
        "report" => Ok(Command::Trouble(parse_report(rest)?)),
        other if other.starts_with('-') => Err(texts::unknown_command(other)),
        other => named(other, rest),
    }
}

/// Reads `--app` and `--flavor`; every other word stays, in order.
fn named(name: &str, rest: &[String]) -> Result<Command, String> {
    let mut app = None;
    let mut flavor = None;
    let mut words = Vec::with_capacity(rest.len());
    let mut iter = rest.iter();
    while let Some(word) = iter.next() {
        if let Some(value) = option_value(word, "--app", &mut iter)? {
            app = Some(value);
        } else if let Some(value) = option_value(word, "--flavor", &mut iter)? {
            if !FLAVORS.contains(&value.as_str()) {
                return Err(texts::bad_flavor(&value));
            }
            flavor = Some(value);
        } else {
            words.push(word.clone());
        }
    }
    Ok(Command::Named(Named {
        name: name.to_string(),
        words,
        target: target_of(app),
        flavor: flavor.unwrap_or_else(|| "dev".into()),
    }))
}

/// The value of `name`, as `name VALUE` or `name=VALUE`. None when `word` is another.
fn option_value(
    word: &str,
    name: &str,
    iter: &mut std::slice::Iter<'_, String>,
) -> Result<Option<String>, String> {
    if word == name {
        return iter
            .next()
            .cloned()
            .map(Some)
            .ok_or_else(|| texts::needs_value(name));
    }
    Ok(word
        .strip_prefix(name)
        .and_then(|tail| tail.strip_prefix('='))
        .map(str::to_owned))
}

fn serve(o: Options, flavor: String) -> Serve {
    Serve {
        target: target_of(o.target),
        host: o.host,
        port: o.port,
        flavor,
        service: o.service,
        migrate: o.migrate,
        full: o.full,
        debug: o.debug,
    }
}

fn target_of(text: Option<String>) -> Target {
    Target::parse(&text.unwrap_or_else(|| DEFAULT_TARGET.into()))
}

/// Reads the options that `command` allows. `--name value` and `--name=value`
/// both work. A word that does not start with `-` is the target.
fn read(command: &str, rest: &[String], allowed: &[&str]) -> Result<Options, String> {
    let mut found = Options::default();
    let mut words = rest.iter();
    while let Some(arg) = words.next() {
        if !arg.starts_with('-') {
            if found.target.is_some() {
                return Err(texts::extra_target(arg));
            }
            found.target = Some(arg.clone());
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        if command == "run" && name.starts_with("--debug") {
            return Err(debug::ONLY_DEV.into());
        }
        if !allowed.contains(&name) {
            return Err(texts::unknown_option(name, command));
        }
        let next = words.as_slice().first();
        if let Some(taken) = Debug::read(&mut found.debug, name, inline.as_deref(), next)? {
            if taken {
                words.next();
            }
            continue;
        }
        // Options without a value: the next word is not their value.
        if ["--migrate", "--json", "--graph", "--imports", "--full"].contains(&name) {
            if inline.is_some() {
                return Err(format!("{name} takes no value. Write {name}"));
            }
            found.migrate |= name == "--migrate";
            found.json |= name == "--json";
            found.graph |= name == "--graph";
            found.imports |= name == "--imports";
            found.full |= name == "--full";
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => words
                .next()
                .cloned()
                .ok_or_else(|| texts::needs_value(name))?,
        };
        match name {
            "--host" if value.is_empty() => return Err(texts::needs_value(name)),
            "--host" => found.host = Some(value),
            "--service" if value.is_empty() => return Err(texts::needs_value(name)),
            "--service" => found.service = Some(value),
            "--port" => found.port = Some(value.parse().map_err(|_| texts::bad_port(&value))?),
            _ => {
                if !FLAVORS.contains(&value.as_str()) {
                    return Err(texts::bad_flavor(&value));
                }
                found.flavor = Some(value);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{Command, parse};

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn no_words_shows_help() {
        assert_eq!(parse(&[]), Ok(Command::Help));
        assert_eq!(parse(&words("--help")), Ok(Command::Help));
        assert_eq!(parse(&words("--version")), Ok(Command::Version));
    }

    #[test]
    fn dev_defaults_to_app_py_and_dev_flavor() {
        let Ok(Command::Dev(serve)) = parse(&words("dev")) else {
            panic!("not dev")
        };
        assert_eq!(serve.target.source, "app.py");
        assert_eq!(serve.flavor, "dev");
        assert_eq!(serve.port, None);
        assert!(!serve.full);
        let Ok(Command::Dev(full)) = parse(&words("dev --full shop.py")) else {
            panic!("not dev")
        };
        assert!(full.full && full.target.source == "shop.py");
        assert!(parse(&words("run --full")).is_err());
    }

    #[test]
    fn run_reads_every_option() {
        let args = words("run shop/app.py:api --port 8000 --host=0.0.0.0 --flavor uat");
        let Ok(Command::Run(serve)) = parse(&args) else {
            panic!("not run")
        };
        assert_eq!(serve.target.name.as_deref(), Some("api"));
        assert_eq!(
            (serve.port, serve.host.as_deref(), serve.flavor.as_str()),
            (Some(8000), Some("0.0.0.0"), "uat")
        );
        let Ok(Command::Run(plain)) = parse(&words("run")) else {
            panic!("not run")
        };
        assert_eq!(plain.flavor, "release");
    }

    #[test]
    fn migrate_of_run_takes_no_value() {
        let Ok(Command::Run(serve)) = parse(&words("run --migrate shop.py")) else {
            panic!("not run")
        };
        assert!(serve.migrate);
        assert_eq!(serve.target.source, "shop.py");
        assert!(parse(&words("run --migrate=yes")).is_err());
        assert!(parse(&words("dev --migrate")).is_err());
        let Ok(Command::Named(named)) = parse(&words("migrate --approve abc --flavor uat")) else {
            panic!("not named")
        };
        assert_eq!((named.name.as_str(), named.words), ("migrate", words("--approve abc")));
    }

    #[test]
    fn check_and_child() {
        let Ok(Command::Check(check)) = parse(&words("check --flavor release")) else {
            panic!("not check")
        };
        assert_eq!(check.flavor, "release");
        assert!(!check.json);
        let Ok(Command::Check(check)) = parse(&words("check --json shop.py")) else {
            panic!("not check")
        };
        assert!(check.json && !check.graph);
        assert_eq!(check.target.source, "shop.py");
        let Ok(Command::Check(check)) = parse(&words("check --graph")) else {
            panic!("not check")
        };
        assert!(check.graph);
        assert!(parse(&words("check --json=1")).is_err());
        let Ok(Command::Child(child)) = parse(&words("_child app.py --host 127.0.0.1")) else {
            panic!("not child")
        };
        assert_eq!(child.host.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn an_unknown_word_is_a_named_command_with_its_words() {
        let Ok(Command::Named(named)) = parse(&words("db status --database logs --app shop.py --flavor uat")) else {
            panic!("not named")
        };
        assert_eq!(named.name, "db");
        assert_eq!(named.words, words("status --database logs"));
        assert_eq!(named.target.source, "shop.py");
        assert_eq!(named.flavor, "uat");
        let Ok(Command::Named(plain)) = parse(&words("db")) else {
            panic!("not named")
        };
        assert_eq!(plain.flavor, "dev");
    }

    #[test]
    fn engine_words_never_become_named_commands() {
        for word in ["_child", "advise", "audit", "call", "check", "config", "dev", "doctor", "explain", "help", "info", "install", "join", "list", "new", "remove", "report", "run", "secrets", "split", "update"] {
            assert!(!matches!(parse(&words(word)), Ok(Command::Named(_))), "{word} is an engine word");
        }
    }

    #[test]
    fn wrong_arguments_say_what_to_change() {
        assert!(parse(&words("--bogus")).unwrap_err().contains("unknown command --bogus"));
        assert!(
            parse(&words("dev --flavor uat"))
                .unwrap_err()
                .contains("unknown option --flavor for dev")
        );
        assert!(
            parse(&words("run --port 70000"))
                .unwrap_err()
                .contains("0 to 65535")
        );
        assert!(
            parse(&words("run --flavor prod"))
                .unwrap_err()
                .contains("dev, uat or release")
        );
        assert!(
            parse(&words("run --port"))
                .unwrap_err()
                .contains("--port needs a value")
        );
        assert!(
            parse(&words("run a.py b.py"))
                .unwrap_err()
                .contains("only one TARGET")
        );
        assert!(parse(&words("--help now")).is_err());
    }
}
