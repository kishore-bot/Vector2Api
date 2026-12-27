//! The words of `vector2 test --fuzz` for an app.

use std::time::Duration;

pub const USAGE: &str = "vector2 test --fuzz [--app app.py[:name]] [--flavor dev] [--seconds 60] [--cases 100] \
[--seed 0] [--route 'GET /path'] [--case NUMBER]";

/// The most cases of one route.
const MAX_CASES: usize = 100_000;

/// What the developer asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub app: String,
    pub time: Duration,
    pub cases: usize,
    pub seed: u64,
    /// `METHOD path` or `Unit.method`.
    pub route: Option<String>,
    /// One case only, to repeat a finding.
    pub case: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Self { app: "app.py".to_owned(), time: Duration::from_secs(60), cases: 100, seed: 0, route: None, case: None }
    }
}

/// Reads the words after `vector2 test`.
///
/// # Errors
/// A word is not known, given twice or has a value that it cannot have.
pub fn parse(words: &[String]) -> Result<Options, String> {
    let mut words = words.iter();
    if words.next().is_none_or(|word| word != "--fuzz") {
        return Err(USAGE.to_owned());
    }
    let mut found = Options::default();
    let mut seen = Vec::new();
    while let Some(word) = words.next() {
        let value = words.next().ok_or_else(|| format!("{word} needs a value. {USAGE}"))?;
        if seen.contains(&word) {
            return Err(format!("{word} is given twice"));
        }
        seen.push(word);
        let number = || value.parse::<u64>().map_err(|_| format!("{word} takes a whole number, not {value}"));
        let size = || usize::try_from(number()?).map_err(|_| format!("{value} is too large for {word}"));
        match word.as_str() {
            "--app" => found.app.clone_from(value),
            "--flavor" if value == "dev" => {}
            "--flavor" => return Err("fuzz runs only in the flavor dev".to_owned()),
            "--seconds" => found.time = Duration::from_secs(number()?.clamp(1, 86_400)),
            "--cases" => found.cases = size()?.clamp(1, MAX_CASES),
            "--seed" => found.seed = number()?,
            "--route" => found.route = Some(value.clone()),
            "--case" => found.case = Some(size()?),
            _ => return Err(format!("{word} is not known. {USAGE}")),
        }
    }
    if found.case.is_some() && found.route.is_none() {
        return Err("--case repeats one case of one route, so it needs --route".to_owned());
    }
    Ok(found)
}
