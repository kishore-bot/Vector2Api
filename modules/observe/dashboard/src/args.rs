//! `vector2 dashboard [--app FILE] [--flavor F] [--routes-every SECONDS]`

use std::time::Duration;

use crate::source::App;

pub(crate) const HELP: &str = "vector2 dashboard [--app FILE] [--flavor F] [--routes-every SECONDS]
  Requests, errors and routes of the app that runs from this folder, as this user.
  The app needs [pulse] enabled = true. Ctrl+C quits, Enter reads the routes again.
  --routes-every  how often the route table is read (30; 0: only at start and on Enter).
                  Each read is one `vector2 pulse --json`, which imports the app.
";

#[derive(Debug)]
pub(crate) struct Args {
    pub app: App,
    pub routes_every: Option<Duration>,
}

/// `None`: the help is asked for.
pub(crate) fn parse(words: &[String]) -> Result<Option<Args>, String> {
    let mut args = Args {
        app: App::default(),
        routes_every: Some(Duration::from_secs(30)),
    };
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if word == "--help" || word == "-h" {
            return Ok(None);
        }
        let (name, joined) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        if !matches!(name, "--app" | "--flavor" | "--routes-every") {
            return Err(format!("unknown word {word}"));
        }
        let value = joined
            .or_else(|| words.next().cloned())
            .ok_or_else(|| format!("{name} needs a value"))?;
        match name {
            "--app" => args.app.target = Some(value),
            "--flavor" => args.app.flavor = Some(value),
            _ => {
                let seconds: u64 = value
                    .parse()
                    .map_err(|_| "--routes-every needs whole seconds".to_owned())?;
                // Each read imports the app, so not more often than this.
                args.routes_every = (seconds > 0).then(|| Duration::from_secs(seconds.max(5)));
            }
        }
    }
    Ok(Some(args))
}
