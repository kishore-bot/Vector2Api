//! The module commands of `vector2`: install, update, remove, list and info. Each one
//! works out everything first and changes files only at the end.

pub(crate) mod age;
mod env;
mod install;
pub(crate) mod installer;
mod job;
mod listing;
mod needs;
pub(crate) mod published;
mod remove;
mod running;
mod scan;
mod update;

pub use env::{Behind, Env, UPDATE, dist_of};
pub use job::Job;

/// Runs one command in the app folder of `env`, and gives the exit code. The error
/// text is printed as `error: ...` by the caller.
pub fn run(env: &Env, job: &Job) -> Result<i32, String> {
    match job {
        Job::Install { names, from } => install::install(env, names, from.as_deref()),
        Job::Update { version, from, modules_only: false } => return update::update(env, version.as_deref(), from.as_deref()),
        Job::Update { from, modules_only: true, .. } => update::modules(env, from.as_deref(), true),
        Job::Remove { names } => remove::remove(env, names),
        Job::List => listing::list(env),
        Job::Info { name } => listing::info(env, name),
    }
    .map(|()| 0)
}
