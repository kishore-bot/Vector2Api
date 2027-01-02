//! Every line that the command prints for the developer, in one place.

/// The version of the engine, from the workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
vector2: Vector2API, typed Python classes served by a Rust engine.

Usage:
  vector2 dev [TARGET] [--host HOST] [--port PORT] [--full] [--debug [PORT]] [--debug-wait]
      Serve the app. Load it again after each change of a .py or .toml file.
      A mistake in the code keeps the old version running; one in a start hook
      does not, as the old one has stopped by then. --full starts a fresh
      process for every change. --debug opens a port for a debugger on
      this computer (5678); --debug-wait waits for it before the app is loaded.
  vector2 run [TARGET] [--flavor FLAVOR] [--host HOST] [--port PORT] [--migrate]
      Serve the app as vector.toml says. FLAVOR is release (the default), uat or dev.
      Outside dev it first looks at each database and does not start when one is
      behind. --migrate applies the safe changes first.
  vector2 check [TARGET] [--flavor FLAVOR] [--json] [--graph] [--imports]
      Import the app, print its routes, and say what is wrong: wiring, contracts,
      borders between features, settings of every flavor. No port, no database.
      --json answers in one line for editors and coding agents.
      --graph prints what needs what as a Mermaid graph, circles marked.
      --imports prints what each library costs to load and which of them could wait.
      Importing runs the app's code: check trusted code only.
  vector2 advise [TARGET] [--flavor FLAVOR] [--show] [--json] [--ask QUESTION] [--check N]
                 [--allow | --forbid]
      What is wrong, why, and the ways out. An AI adds to it when you allow it:
      --show prints what would be sent, --allow says yes to the built-in one.
  vector2 explain [TARGET] [--flavor FLAVOR] [--json]
      What the app is made of, every way into it and who may enter. No port,
      no database.
  vector2 call METHOD PATH [--url URL] [--app FILE] [--json] [--wait SECONDS]
  vector2 call NAME [key=value ...] [--app FILE] [--json]
                    both take --header \"Name: value\", --cookie name=value,
                    --form title=tea and --form photo=@cat.png
      Send one request to a route of the app, in dev only. The body comes on
      standard input, the token in VECTOR_TOKEN. Without --url the app is
      started for this one request.
  vector2 config show [--flavor FLAVOR]
  vector2 config explain SECTION.KEY [--flavor FLAVOR]
  vector2 config diff FLAVOR FLAVOR
  vector2 config check [--flavor FLAVOR] [--json]
      What each setting of the app in this folder is, and where it comes from.
      No app start, no network, no secret is printed. check: the rules of each
      flavor, exit code 1 on a broken one.
  vector2 secrets init [--flavor FLAVOR]
      Make the key of a flavor, once, before its first secret. Keep a copy.
  vector2 secrets set|remove NAME [--flavor FLAVOR]
  vector2 secrets list|services [--flavor FLAVOR]
      The encrypted secrets of the app in this folder. The flavor is dev by
      default. A value is asked for, never given as a word.
  vector2 secrets rotate|retire [--flavor FLAVOR]
      rotate: a new key seals every secret again, the old one still opens them.
      retire: removes the old key, once every server has the new one.
  vector2 doctor [--flavor FLAVOR] [--app FILE] [--json]
      Whether this computer can run the app: Python, modules, port, databases,
      certificates, disk. Changes nothing. Exit code 1 on a fault.
  vector2 report [--flavor FLAVOR] [--app FILE] [--save FILE | --send | --clear]
      What failed in the engine and whether it got slower, as a text for its
      maker. Names nothing of the app and sends nothing; --send shows it, asks,
      and sends it after a yes. --clear forgets the kept failures.
  vector2 audit [--app FILE] [--save FILE | --offline FILE]
      Known faults in the packages of the project. Sends their names and versions
      to api.osv.dev, nothing else. Exit code 1 on a fault, 2 when it could not
      check.
  vector2 update [VERSION] [--from FOLDER]
      The engine and all modules of this Python to the newest version, or to
      VERSION, with their lines in pyproject.toml. FOLDER holds the wheels when
      there is no network. An older version is refused.
  vector2 new NAME [--shape monolith|modular|services] [--from FOLDER] [--no-install]
              [--no-container]
      A new app in the folder NAME, with one feature and .venv. A released
      vector2 takes the packages of its release; else FOLDER holds the wheels. It
      also gets a Containerfile.
  vector2 new container [--app FILE]
      Containerfile and .dockerignore for an app that is there.
  vector2 new feature NAME [FIELD:TYPE ...] [--small] [--service SERVICE] [--app FILE]
      A new feature in features/NAME, given to App(...). Fields: title:str price:Decimal.
  vector2 split NAME [--dry-run] [--app FILE]
  vector2 join NAME [--into SERVICE] [--dry-run] [--app FILE]
      Give a feature its own service, or take it back. Only vector.toml changes,
      and a plan for the data is written. Both import the app.
  vector2 NAME [WORDS] [--app FILE] [--flavor FLAVOR]
      Run a command of a module in use, for example vector2 db status. The
      flavor is dev by default. `vector2 help` lists the commands.
  vector2 --version
  vector2 --help

TARGET is app.py (the default), folder/file.py or package.module.
Add :NAME to pick an App when the file has more than one, for example app.py:api.
";

pub fn version_line() -> String {
    format!("vector2 {VERSION}")
}

pub fn no_folder(folder: &str) -> String {
    format!("no such folder: {folder}")
}

pub fn unknown_command(word: &str) -> String {
    format!("unknown command {word}. Run: vector2 --help")
}

/// A word that modules of the catalog give, but no module in use does. `first` is
/// installed; `others` are named after it, so the developer can choose.
pub fn needs_module(word: &str, needs: &str, first: &str, others: &[String]) -> String {
    let mut line = format!("vector2 {word} needs {needs}. Run: vector2 install {first}");
    if !others.is_empty() {
        line.push_str(" or ");
        line.push_str(&others.join(", "));
    }
    line
}

pub fn unknown_option(option: &str, command: &str) -> String {
    format!("unknown option {option} for {command}. Run: vector2 --help")
}

pub fn extra_target(word: &str) -> String {
    format!("only one TARGET is allowed, not {word}")
}

pub fn bad_port(text: &str) -> String {
    format!("--port needs a number from 0 to 65535, not {text:?}")
}

pub fn bad_flavor(text: &str) -> String {
    format!("--flavor must be dev, uat or release, not {text:?}")
}

pub fn needs_value(option: &str) -> String {
    format!("{option} needs a value")
}

/// The line that says the app is ready. With `http_tcp` off only HTTP/3
/// answers, so the line says how a browser or curl can reach it too.
/// After a new version that did not start: what serves now. `hooks`: it was loaded, so
/// a start hook may have been in the way of the version that still runs.
pub fn still_serves(since: &str, hooks: bool) -> String {
    let of = if since.is_empty() { "before".to_string() } else { format!("of {since}") };
    let mut line = format!("The version {of} still serves. Save again to retry");
    if hooks {
        line.push_str(". A start hook that cannot run beside it: @on_start(alone=True)");
    }
    line
}

pub fn ready_line(url: &str, seconds: f64, http_tcp_off: bool) -> String {
    let mut line = format!("ready  {url} in {seconds:.2} s");
    if http_tcp_off {
        line.push_str(" (HTTP/3 only; for browsers and curl set http_tcp = true in [server])");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::ready_line;

    #[test]
    fn ready_line_says_when_only_http3_answers() {
        let plain = ready_line("https://127.0.0.1:8446", 0.08, false);
        assert_eq!(plain, "ready  https://127.0.0.1:8446 in 0.08 s");
        let hint = ready_line("https://127.0.0.1:8446", 0.08, true);
        assert!(hint.starts_with(&plain));
        assert!(hint.contains("HTTP/3 only"));
        assert!(hint.contains("http_tcp = true in [server]"));
    }
}
