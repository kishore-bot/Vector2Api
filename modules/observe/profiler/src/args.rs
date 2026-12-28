//! `vector2 profiler [--pid PID] [--seconds N] [--rate HZ] [--json]`

pub(crate) const HELP: &str = "vector2 profiler [--pid PID] [--seconds N] [--rate HZ] [--json]
  Samples the CPU time of the Python code of one running worker and writes a
  report to .vector/profile/, readable by you only.
  --pid      the worker (needed when more than one is found here)
  --seconds  how long, 1 to 60 (10)
  --rate     samples each second, 1 to 10000 (1000)
  --json     print one JSON line: the 20 functions with the most own time
";

pub(crate) const MOST_SECONDS: u32 = 60;
const MOST_RATE: u32 = 10_000;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Args {
    pub pid: Option<u32>,
    pub seconds: u32,
    pub rate: u32,
    pub json: bool,
}

fn number(name: &str, value: &str, most: u32) -> Result<u32, String> {
    value
        .parse()
        .ok()
        .filter(|found| (1..=most).contains(found))
        .ok_or_else(|| format!("{name} must be a whole number from 1 to {most}"))
}

/// `None`: the help is asked for.
pub(crate) fn parse(words: &[String]) -> Result<Option<Args>, String> {
    let mut args = Args {
        pid: None,
        seconds: 10,
        rate: 1000,
        json: false,
    };
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if word == "--help" || word == "-h" {
            return Ok(None);
        }
        if word == "--json" {
            args.json = true;
            continue;
        }
        let (name, joined) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        if !matches!(name, "--pid" | "--seconds" | "--rate") {
            return Err(format!("unknown word {word}"));
        }
        let value = joined
            .or_else(|| words.next().cloned())
            .ok_or_else(|| format!("{name} needs a value"))?;
        match name {
            "--pid" => args.pid = Some(number(name, &value, i32::MAX.unsigned_abs())?),
            "--seconds" => args.seconds = number(name, &value, MOST_SECONDS)?,
            _ => args.rate = number(name, &value, MOST_RATE)?,
        }
    }
    Ok(Some(args))
}
