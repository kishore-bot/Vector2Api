//! The words that write: `generate`, `migrate`, `apply`, `dev` and `rollback`.
//! The caller holds the migration lock.

use v2_sql::Dialect;

use crate::apply::{self, pending};
use crate::error::Error;
use crate::history;
use crate::plan::plan;
use crate::rollback;
use crate::snapshot::same;
use crate::sql::Sql;
use crate::state::schema_after;
use crate::step::{Risk, Step, describe};
use crate::{DONE, WAITS};

use super::{Action, Job, Seen};

pub(super) async fn run<S: Sql>(sql: &mut S, job: &Job<'_>) -> Result<(i64, String), Error> {
    let Job { d, call, words, options, .. } = *job;
    let (action, dev) = (words.action, call.flavor == "dev");
    if !dev && matches!(action, Action::Generate | Action::Dev) {
        return Err(Error::Usage("generate migrations in dev and deploy the reviewed files".into()));
    }
    if !dev && !words.renames.is_empty() {
        return Err(Error::Usage("--rename writes a migration, which is done in dev".into()));
    }
    let mut seen = job.read(sql).await?;
    if let Some(text) = seen.drift() {
        return Err(Error::Drift(format!("schema drift, the database differs from its history:\n{text}")));
    }
    let mut report = seen.header(&call.flavor);
    let writes = dev && matches!(action, Action::Generate | Action::Migrate | Action::Dev);
    let mut generated = false;
    if writes && seen.unrecorded(&job.target) {
        report.push_str(&generate(job, &mut seen)?);
        generated = true;
    } else if writes && !words.renames.is_empty() {
        return Err(Error::Usage("no new model changes to rename, check the latest migration".into()));
    }
    if action == Action::Generate {
        return Ok((DONE, report));
    }
    if action == Action::Rollback {
        let done = rollback::locked(sql, d, &seen.revisions, words.approve.as_deref(), options).await;
        return match done {
            Ok(done) => {
                report.push_str(&format!("\nRolled back {} migration(s)", done.applied.len()));
                Ok((DONE, report))
            }
            Err(Error::Approval { token, review }) => Ok((
                WAITS,
                format!(
                    "{report}\n{review}\nNothing was changed. To roll back exactly this plan:\n  \
                     vector2 db rollback --approve {token} {}",
                    call.at()
                ),
            )),
            Err(error) => Err(error),
        };
    }
    // The models must match the revisions before anything runs.
    if seen.unrecorded(&job.target) {
        return Err(Error::Plan("models have unrecorded changes, run vector2 db generate in dev".into()));
    }
    if action == Action::Dev {
        unsafe_is_refused(d, job, &seen)?;
    }
    let approve = words.approve.as_deref();
    match apply::locked(sql, d, &seen.revisions, &job.target, approve, options).await {
        Ok(done) if done.applied.is_empty() && done.built.is_empty() && done.steps.is_empty() => {
            report.push_str("\nNo pending changes");
        }
        Ok(done) => {
            for name in &done.built {
                report.push_str(&format!("\nBuilt index {name}"));
            }
            for name in &done.steps {
                report.push_str(&format!("\nApplied {name}"));
            }
            if !done.applied.is_empty() {
                report.push_str(&format!("\nApplied {} migration(s)", done.applied.len()));
            }
        }
        Err(Error::Approval { token, review }) => {
            report.push_str(&format!(
                "\n{review}\nNot applied: these steps need a yes. Nothing was changed in the database. \
                 To apply exactly this plan:\n  vector2 migrate --approve {token} {}",
                call.at()
            ));
            if generated {
                report.push_str(
                    "\nIf a column or table was only renamed, delete the new file in migrations/ \
                     and run it again with --rename old=new",
                );
            }
            return Ok((WAITS, report));
        }
        Err(error) => return Err(error),
    }
    Ok((DONE, report))
}

/// Writes the revision for the changes of the models, and says what it does.
fn generate(job: &Job<'_>, seen: &mut Seen) -> Result<String, Error> {
    let latest = schema_after(&seen.revisions, seen.revisions.len());
    let steps = plan(job.d, &latest, &job.target, &job.words.renames)?;
    if job.words.action == Action::Dev && steps.iter().any(|step| step.risk != Risk::Safe) {
        return Err(refused(job, &steps));
    }
    let name = if job.words.name.is_empty() { "models" } else { job.words.name.as_str() };
    let folder = job.call.migrations();
    let revision =
        history::append(&folder, &seen.revisions, name, job.target.clone(), job.words.renames.clone())?;
    let text = format!("\nGenerated {:04}_{}\n{}", revision.body.version, revision.body.name, describe(&steps));
    seen.revisions.push(revision);
    debug_assert!(same(&schema_after(&seen.revisions, seen.revisions.len()), &job.target));
    Ok(text)
}

/// `vector2 dev` never runs a step that a person has to read.
fn unsafe_is_refused(d: &dyn Dialect, job: &Job<'_>, seen: &Seen) -> Result<(), Error> {
    let all: Vec<Step> = pending(d, &seen.revisions, seen.count)?
        .into_iter()
        .flat_map(|(_, steps)| steps)
        .collect();
    if all.iter().any(|step| step.risk != Risk::Safe) {
        return Err(refused(job, &all));
    }
    Ok(())
}

fn refused(job: &Job<'_>, steps: &[Step]) -> Error {
    let at = job.call.at();
    Error::Plan(format!(
        "not done: these changes need a person.\n{}\nNothing was changed. Run: vector2 migrate {at} \
         (with --rename old=new for a column or table that was renamed)",
        describe(steps)
    ))
}
