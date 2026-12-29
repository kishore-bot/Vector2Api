//! The definition of a saga, from the jobs that `@saga` marked.

use std::collections::{HashMap, HashSet};

use v2_sdk::Error;

use crate::add::refused;
use crate::registry::Job;

/// What a marked method is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// A job of its own.
    Job,
    /// A step, at its place in the class. `undo`: the method name; None when the
    /// step cannot be undone.
    Step { index: usize, undo: Option<String> },
    Undo,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Step {
    /// The method, which is also the name of its answer.
    pub(crate) method: String,
    /// `Class.method` of the step and of its undo.
    pub(crate) job: String,
    pub(crate) undo: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Saga {
    pub(crate) name: String,
    pub(crate) steps: Vec<Step>,
    /// The step names and undos in their order. A running saga keeps the one it
    /// started with, and goes on only while it is the same.
    pub(crate) shape: String,
}

/// A step as it was found: its place, its job and the name of its undo.
type Marked<'a> = (usize, &'a Job, Option<&'a String>);

fn method(job: &str) -> &str {
    job.split_once('.').map_or(job, |(_, method)| method)
}

/// The sagas of the jobs of an app, by the name of the class.
pub(crate) fn sagas(jobs: &[Job]) -> Result<HashMap<String, Saga>, Error> {
    let mut found: HashMap<&str, Vec<Marked<'_>>> = HashMap::new();
    let mut undos: HashSet<&str> = HashSet::new();
    for job in jobs {
        let class = job.name.split_once('.').map_or(job.name.as_str(), |(class, _)| class);
        match &job.part {
            Part::Job => {}
            Part::Step { index, undo } => found.entry(class).or_default().push((*index, job, undo.as_ref())),
            Part::Undo => {
                undos.insert(job.name.as_str());
            }
        }
    }
    let mut made = HashMap::with_capacity(found.len());
    for (class, mut steps) in found {
        steps.sort_by_key(|step| step.0);
        let saga = saga(class, &steps, &mut undos)?;
        check_parameters(&saga, jobs)?;
        made.insert(class.to_owned(), saga);
    }
    if let Some(left) = undos.iter().next() {
        return Err(refused(format!("{left} is an undo that no step of its saga names")));
    }
    Ok(made)
}

fn saga(class: &str, found: &[Marked<'_>], undos: &mut HashSet<&str>) -> Result<Saga, Error> {
    let mut steps = Vec::with_capacity(found.len());
    let mut shape = String::new();
    for (place, (index, job, undo)) in found.iter().enumerate() {
        if *index != place {
            return Err(refused(format!("the saga {class} has two steps at one place, or a gap")));
        }
        if job.schedule.is_some() {
            return Err(refused(format!("{}: a step of a saga has no schedule", job.name)));
        }
        let undo = match undo {
            Some(undo) => {
                let name = format!("{class}.{undo}");
                if !undos.remove(name.as_str()) {
                    return Err(refused(format!(
                        "{}: undo={undo} names no undo of this saga, or another step uses it. Write one \
                         method for each step",
                        job.name
                    )));
                }
                Some(name)
            }
            None => None,
        };
        let name = method(&job.name);
        shape.push_str(name);
        shape.push('<');
        shape.push_str(undo.as_deref().map_or("-", method));
        shape.push(' ');
        steps.push(Step { method: name.to_owned(), job: job.name.clone(), undo });
    }
    Ok(Saga { name: class.to_owned(), steps, shape: shape.trim_end().to_owned() })
}

/// A step gets what the saga was started with, which is what its first step
/// takes, and the answers of the steps before it, by their names. An undo also
/// gets the answer of its own step.
fn check_parameters(saga: &Saga, jobs: &[Job]) -> Result<(), Error> {
    let job = |name: &str| jobs.iter().find(|job| job.name == name);
    let Some(first) = saga.steps.first().and_then(|step| job(&step.job)) else { return Ok(()) };
    let input = &first.parameters;
    for (place, step) in saga.steps.iter().enumerate() {
        if input.contains(&step.method) {
            return Err(refused(format!(
                "{}: a step and an input of the saga are both named {}. Rename one",
                step.job, step.method
            )));
        }
        // How many answers there are for the step, and for its undo.
        for (name, answered) in [(Some(&step.job), place), (step.undo.as_ref(), place + 1)] {
            let Some(job) = name.and_then(|name| job(name)) else { continue };
            let given = |needed: &String| {
                input.contains(needed) || saga.steps[..answered].iter().any(|step| &step.method == needed)
            };
            // The first step is where the input is said.
            let first_step = place == 0 && answered == 0;
            if let Some(missing) = job.required.iter().find(|needed| !first_step && !given(needed)) {
                return Err(refused(format!(
                    "{}: {missing} is neither an input of the saga (a parameter of {}) nor the name of an \
                     earlier step",
                    job.name, first.name
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
