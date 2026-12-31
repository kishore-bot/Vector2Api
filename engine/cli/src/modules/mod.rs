//! The module commands of `vector2`: install, remove, list and info. Each one
//! works out everything first and changes files only at the end.

mod env;
mod install;
pub(crate) mod installer;
mod job;
mod listing;
mod needs;
pub(crate) mod published;
mod remove;
mod scan;

pub use env::{Env, dist_of};
pub use job::Job;

/// Runs one command in the app folder of `env`. The error text is printed as
/// `error: ...` by the caller.
pub fn run(env: &Env, job: &Job) -> Result<(), String> {
    match job {
        Job::Install { names, from } => install::install(env, names, from.as_deref()),
        Job::Remove { names } => remove::remove(env, names),
        Job::List => listing::list(env),
        Job::Info { name } => listing::info(env, name),
    }
}
