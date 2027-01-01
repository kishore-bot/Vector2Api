//! The advisor of the engine. `complete` gives every problem of `check` why it is
//! bad and the ways out, with no AI. `run` is `vector2 advise`, which may ask a
//! model. The engine finds the facts; a model never decides them.

mod address;
mod advise;
mod answer;
mod ask;
mod change;
mod chat;
mod filter;
mod files;
mod harmless;
mod hide;
mod hosted;
mod http;
mod known;
mod named;
mod project;
mod prompt;
mod reader;
mod store;
mod text;
mod tokens;
#[cfg(test)]
mod ways;

use std::io::{Read, Write};
use std::path::PathBuf;

pub use advise::advise;
pub use chat::{Talk, chat};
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
    /// The yes or no to Vector2 AI for this app, on this computer.
    pub allow: Option<bool>,
    /// The key comes on standard input, for an editor that keeps it.
    pub key_stdin: bool,
    /// One question to the assistant.
    pub ask: Option<String>,
    /// A talk as JSON comes on standard input, for an editor.
    pub talk_stdin: bool,
    /// Try change N of the last answer in a copy. This runs its code.
    pub check: Option<usize>,
}

/// One JSON text to our own server, for `vector2 report --send`. Gives the status.
///
/// # Errors
/// It cannot be reached or does not answer.
pub fn post_json(url: &str, body: &str) -> Result<u16, String> {
    http::post(url, &[], body.as_bytes(), std::time::Duration::from_secs(15))
        .map(|answer| answer.status)
        .map_err(|failure| match failure {
            http::Failure::Connect(_) => "the server cannot be reached. Nothing was sent".to_owned(),
            // The connection was there, so the text may have arrived.
            _ => "the server did not answer. The text may have been sent".to_owned(),
        })
}

fn input(most: u64) -> Option<String> {
    let mut text = String::new();
    std::io::stdin().take(most).read_to_string(&mut text).ok()?;
    Some(text)
}

/// A question to the assistant: the answer as it comes. With `--json` each part is
/// one line `{"piece": "..."}` and the last line is the whole answer.
fn talk(args: &Args) -> i32 {
    let talk = match args.talk_stdin {
        true => input(128 * 1024).and_then(|text| serde_json::from_str(&text).ok()),
        false => {
            let key = args.key_stdin.then(|| input(4096)).flatten();
            Some(Talk { key, question: args.ask.clone().unwrap_or_default(), talk: Vec::new() })
        }
    };
    let Some(talk) = talk else {
        eprintln!("error: the talk on standard input cannot be read");
        return 1;
    };
    let mut told = |piece: &str| {
        if piece.is_empty() {
            return;
        }
        let mut out = std::io::stdout().lock();
        // A reader that left is not an error: the answer just stops.
        let _ = match args.json {
            true => writeln!(out, "{}", serde_json::json!({ "piece": piece })),
            false => write!(out, "{piece}"),
        };
        let _ = out.flush();
    };
    let answer = chat(args, &talk, &mut told);
    if args.json {
        println!("\n{}", serde_json::to_string(&answer).unwrap_or_default());
    } else {
        println!();
        println!("{}", text::told(&answer, false));
        if let Some(error) = &answer.error {
            eprintln!("error: {error}");
        }
    }
    i32::from(answer.error.is_some())
}

/// Prints the answer. 0: fine, 1: it could not be done.
pub fn run(args: &Args) -> i32 {
    address::from_command(args.json);
    if args.ask.is_some() || args.talk_stdin {
        return talk(args);
    }
    let key = args.key_stdin.then(|| input(4096)).flatten();
    if args.key_stdin && key.is_none() {
        eprintln!("error: the key on standard input cannot be read");
        return 1;
    }
    let answer = advise(args, key);
    if args.json {
        println!("\n{}", serde_json::to_string(&answer).unwrap_or_default());
    } else {
        println!("{}", text::told(&answer, args.allow.is_none() && !args.status));
        if let Some(error) = &answer.error {
            eprintln!("error: {error}");
        }
    }
    i32::from(answer.error.is_some())
}

#[cfg(test)]
mod report_tests {
    use std::io::Read as _;

    use super::post_json;

    #[test]
    fn a_server_that_hangs_up_does_not_mean_that_nothing_was_sent() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/report", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            let _ = peer.read(&mut [0; 1024]);
        });
        let error = post_json(&url, "{}").unwrap_err();
        server.join().unwrap();
        assert!(error.contains("may have been sent"), "{error}");
        let nobody = post_json("http://127.0.0.1:1/report", "{}").unwrap_err();
        assert!(nobody.contains("Nothing was sent"), "{nobody}");
    }
}
