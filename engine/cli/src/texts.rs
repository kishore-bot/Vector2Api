//! Every line that the command prints for the developer, in one place.

/// The version of the engine, from the workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
vector2: Vector2API, typed Python classes served by a Rust engine.

Usage:
  vector2 dev [TARGET] [--host HOST] [--port PORT]
      Serve the app. Start it again after each change of a .py or .toml file.
      A mistake in the code keeps the old version running.
  vector2 run [TARGET] [--flavor FLAVOR] [--host HOST] [--port PORT]
      Serve the app as vector.toml says. FLAVOR is release (the default), uat or dev.
  vector2 check [TARGET] [--flavor FLAVOR]
      Import the app, print its routes and check the rules of every flavor.
      Importing runs the app's code: check trusted code only.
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
