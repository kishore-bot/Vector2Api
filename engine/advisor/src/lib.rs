//! The advisor of the engine. `complete` gives every problem of `check` why it is
//! bad and the ways out, with no AI. `run` is `vector2 advise`, which may ask a
//! model. The engine finds the facts; a model never decides them.

mod advise;
mod answer;
mod ask;
mod change;
mod files;
mod http;
mod known;
mod project;
mod prompt;
mod store;
mod text;

use std::io::Read;
use std::path::PathBuf;

pub use advise::advise;
pub use known::complete;

/// The words of `vector2 advise`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    /// Such as `app.py` or `shop.py:api`, seen from `folder`.
    pub target: String,
    /// The folder of the app.
    pub folder: PathBuf,
    pub flavor: String,
    /// The Python that has the engine.
    pub python: PathBuf,
    pub json: bool,
    /// Print what would be sent, and send nothing.
    pub show: bool,
    /// Only the settings and the tokens of today.
    pub status: bool,
    /// The key comes on standard input, for an editor that keeps it.
    pub key_stdin: bool,
}

/// Prints the answer. 0: fine, 1: it could not be done.
pub fn run(args: &Args) -> i32 {
    let mut key = String::new();
    if args.key_stdin && std::io::stdin().take(4096).read_to_string(&mut key).is_err() {
        eprintln!("error: the key on standard input cannot be read");
        return 1;
    }
    let answer = advise(args, args.key_stdin.then_some(key));
    if args.json {
        println!("\n{}", serde_json::to_string(&answer).unwrap_or_default());
    } else {
        println!("{}", text::told(&answer));
        if let Some(error) = &answer.error {
            eprintln!("error: {error}");
        }
    }
    i32::from(answer.error.is_some())
}
