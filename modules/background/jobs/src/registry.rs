//! The jobs that the app declares, as `engine.works/1` gives them, with every
//! option checked. A wrong option stops the start with a text that says what to
//! change.

use std::collections::HashMap;

use v2_sdk::{Error, Val};

use crate::duration::{seconds, whole};
use crate::schedule::cron::Cron;
use crate::saga::{Part, Saga, sagas};
use crate::schedule::{Misfire, Overlap, Schedule, When};

const MOST_JOBS: usize = 256;
const DAY: f64 = 86400.0;

#[derive(Clone, Debug)]
pub(crate) struct Job {
    /// The number that `engine.work/1` takes.
    pub(crate) number: i64,
    pub(crate) name: String,
    pub(crate) retries: i64,
    /// Seconds for one try.
    pub(crate) deadline: i64,
    pub(crate) concurrency: i64,
    pub(crate) priority: i64,
    /// The permission that the caller needs to ask for the job.
    pub(crate) allow: Option<String>,
    pub(crate) aliases: Vec<String>,
    pub(crate) schedule: Option<Schedule>,
    /// The parameters that must be given, and all that may be.
    pub(crate) required: Vec<String>,
    pub(crate) parameters: Vec<String>,
    /// A job of its own, or a step or undo of a saga.
    pub(crate) part: Part,
}

#[derive(Debug, Default)]
pub(crate) struct Registry {
    jobs: Vec<Job>,
    /// Names and aliases.
    by_name: HashMap<String, usize>,
    /// By the name of the class.
    sagas: HashMap<String, Saga>,
}

impl Registry {
    pub(crate) fn get(&self, name: &str) -> Option<&Job> {
        self.by_name.get(name).map(|&at| &self.jobs[at])
    }

    pub(crate) fn saga(&self, name: &str) -> Option<&Saga> {
        self.sagas.get(name)
    }

    pub(crate) fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    /// Every name under which a row may stand.
    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.by_name.keys()
    }

    /// The answer of `engine.works/1`.
    pub(crate) fn read(value: Val) -> Result<Self, Error> {
        let Val::List(items) = value else { return Err(odd()) };
        if items.len() > MOST_JOBS {
            return Err(refused(format!("an app can have up to {MOST_JOBS} jobs; split it")));
        }
        let mut jobs = Vec::with_capacity(items.len());
        for item in items {
            jobs.push(job(item)?);
        }
        Self::of(jobs)
    }

    pub(crate) fn of(jobs: Vec<Job>) -> Result<Self, Error> {
        let mut by_name = HashMap::with_capacity(jobs.len());
        for (at, job) in jobs.iter().enumerate() {
            for name in std::iter::once(&job.name).chain(&job.aliases) {
                if by_name.insert(name.clone(), at).is_some() {
                    return Err(refused(format!("two jobs or aliases are named {name}; give each its own name")));
                }
            }
        }
        let sagas = sagas(&jobs)?;
        Ok(Self { jobs, by_name, sagas })
    }
}

fn odd() -> Error {
    Error::failed("bad_answer", "engine.works/1 gave an answer of another form. Update vector2api")
}

fn refused(message: String) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// `Class.method`, in ASCII, at most 160 characters.
fn well_named(name: &str) -> bool {
    let part = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    name.len() <= 160 && name.split_once('.').is_some_and(|(class, method)| part(class) && part(method))
}

/// `[number, name, options, input schema, about, needs caller]`.
pub(crate) fn job(item: Val) -> Result<Job, Error> {
    let Val::List(parts) = item else { return Err(odd()) };
    let Ok([Val::Int(number), Val::Text(name), Val::List(options), Val::Text(input), ..]) = <[Val; 6]>::try_from(parts)
    else {
        return Err(odd());
    };
    if !well_named(&name) {
        return Err(refused(format!("the job {name} needs an ASCII Class.method name up to 160 characters")));
    }
    let mut given = HashMap::with_capacity(options.len());
    for option in options {
        let Val::List(pair) = option else { return Err(odd()) };
        let Ok([Val::Text(key), value]) = <[Val; 2]>::try_from(pair) else { return Err(odd()) };
        given.insert(key, value);
    }
    let at = |key: &str| given.get(key).cloned().unwrap_or(Val::Null);
    let wrong = |what: String| refused(format!("@job of {name}: {what}"));
    let number_in = |key: &str, low: i64, high: i64| match at(key) {
        Val::Int(found) if (low..=high).contains(&found) => Ok(found),
        _ => Err(wrong(format!("{key} must be a whole number from {low} to {high}"))),
    };
    let time_in = |key: &str, low: f64, high: f64| {
        seconds(&at(key))
            .filter(|found| (low..=high).contains(found))
            .ok_or_else(|| wrong(format!("{key} must be a time from {low} to {high} seconds, such as \"30s\"")))
    };
    let text = |key: &str| match at(key) {
        Val::Text(found) => Ok(found),
        _ => Err(wrong(format!("{key} must be a text"))),
    };
    let (required, parameters) = parameters(&input)?;
    let allow = match at("allow") {
        Val::Null => None,
        Val::Text(found) if !found.is_empty() && !found.contains(char::is_whitespace) => Some(found),
        _ => return Err(wrong("allow must be one permission name".into())),
    };
    let aliases = match at("aliases") {
        Val::List(items) if items.len() <= 8 => items
            .into_iter()
            .map(|alias| match alias {
                Val::Text(alias) if well_named(&alias) => Ok(alias),
                _ => Err(wrong("aliases must be old Class.method names".into())),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(wrong("aliases must be a tuple of up to eight names".into())),
    };
    let every = match at("every") {
        Val::Null => None,
        _ => Some(whole(time_in("every", 1.0, 365.0 * DAY)?)),
    };
    let cron = match at("cron") {
        Val::Null => None,
        _ => Some(text("cron")?),
    };
    let zone = text("timezone")?;
    if zone != "UTC" && cron.is_none() {
        return Err(wrong("set timezone only with cron".into()));
    }
    let when = match (every, cron) {
        (None, None) => None,
        (Some(_), Some(_)) => return Err(wrong("say every or cron, not both".into())),
        (Some(every), None) => Some((When::Every(every), format!("every:{every}"))),
        (None, Some(line)) => {
            let cron = Cron::parse(&line, &zone).map_err(wrong)?;
            Some((When::Cron(cron), format!("cron:{zone}:{}", line.split_whitespace().collect::<Vec<_>>().join(" "))))
        }
    };
    let schedule = match when {
        None => None,
        Some((when, spec)) => {
            if allow.is_some() {
                return Err(wrong("a scheduled job has no caller; remove allow or the schedule".into()));
            }
            if !required.is_empty() {
                return Err(wrong("a scheduled job gets no arguments; give every parameter a default".into()));
            }
            let misfire = match text("misfire")?.as_str() {
                "skip" => Misfire::Skip,
                "run_once" => Misfire::RunOnce,
                "catch_up" => Misfire::CatchUp,
                _ => return Err(wrong("misfire must be skip, run_once or catch_up".into())),
            };
            let overlap = match text("overlap")?.as_str() {
                "allow" => Overlap::Allow,
                "skip" => Overlap::Skip,
                "queue" => Overlap::Queue,
                _ => return Err(wrong("overlap must be allow, skip or queue".into())),
            };
            let grace = whole(time_in("grace", 0.0, DAY)?);
            // No time is reached to the microsecond: nothing would ever run.
            if misfire == Misfire::Skip && grace == 0 {
                return Err(wrong("misfire=\"skip\" needs a grace of at least 1s, such as grace=\"60s\"".into()));
            }
            let max_catch_up = number_in("max_catch_up", 1, 1000)? as usize;
            Some(Schedule { when, spec, misfire, overlap, grace, max_catch_up })
        }
    };
    let part = match given.get("part") {
        Some(Val::Text(part)) if part == "step" => {
            let undo = match text("undo")? {
                undo if undo.is_empty() => None,
                undo => Some(undo),
            };
            Part::Step { index: number_in("step", 0, 63)? as usize, undo }
        }
        Some(Val::Text(part)) if part == "undo" => Part::Undo,
        _ => Part::Job,
    };
    Ok(Job {
        number,
        part,
        retries: number_in("retries", 0, 20)?,
        deadline: whole(time_in("deadline", 0.001, DAY)?),
        concurrency: number_in("concurrency", 1, 64)?,
        priority: number_in("priority", -100, 100)?,
        allow,
        aliases,
        schedule,
        required,
        parameters,
        name,
    })
}

/// The required names and all names of the JSON schema of the parameters.
fn parameters(schema: &str) -> Result<(Vec<String>, Vec<String>), Error> {
    let schema: serde_json::Value = serde_json::from_str(schema).map_err(|_| odd())?;
    let required = schema.get("required").and_then(|list| list.as_array()).into_iter().flatten();
    let required = required.filter_map(|name| name.as_str().map(str::to_owned)).collect();
    let all = schema.get("properties").and_then(|map| map.as_object()).into_iter().flatten();
    Ok((required, all.map(|(name, _)| name.clone()).collect()))
}

#[cfg(test)]
mod tests;
