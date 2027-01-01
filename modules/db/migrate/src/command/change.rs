//! The words that write: `generate`, `migrate`, `apply`, `dev` and `rollback`.
//! The caller holds the migration lock.

use crate::database::{Database, Work};
use crate::error::Error;
use crate::history;
use crate::sql::Sql;
use crate::state::names_of;
use crate::step::{Risk, Step, describe};
use crate::takeover;
use crate::{DONE, WAITS};

use super::{Action, Job, Seen};

pub(super) async fn run<S: Sql, D: Database>(sql: &mut S, job: &Job<'_, D>) -> Result<(i64, String), Error> {
    let Job { d, call, words, options, .. } = *job;
    let (action, dev) = (words.action, call.flavor == "dev");
    if !dev && matches!(action, Action::Generate | Action::Dev) {
        return Err(Error::Usage("generate migrations in dev and deploy the reviewed files".into()));
    }
    if !dev && !words.renames.is_empty() {
        return Err(Error::Usage("--rename writes a migration, which is done in dev".into()));
    }
    if action != Action::Generate {
        // Before the read, which would take a side name for drift.
        d.repair(sql, &names_of(&job.revisions()?, &job.target)).await?;
    }
    let mut seen = job.read(sql).await?;
    if let Some(text) = seen.drift() {
        return Err(Error::Drift(format!("schema drift, the database differs from its history:\n{text}")));
    }
    let mut report = seen.header(&call.flavor);
    let writes = dev && matches!(action, Action::Generate | Action::Migrate | Action::Dev);
    let mut generated = false;
    if writes && seen.unrecorded(&job.target) {
        report.push_str(&generate(job, &seen)?);
        generated = true;
        // With the new file the place of a database without a history may be another.
        seen = job.read(sql).await?;
    } else if writes && !words.renames.is_empty() {
        return Err(Error::Usage("no new model changes to rename, check the latest migration".into()));
    }
    if action == Action::Generate {
        return Ok((DONE, report));
    }
    if action == Action::Rollback {
        let approve = words.approve.as_deref();
        let work = Work { revisions: &seen.revisions, target: &job.target, approve, options };
        let done = d.rollback(sql, work).await;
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
        unsafe_is_refused(job, &seen)?;
    }
    let approve = words.approve.as_deref();
    let work = Work { revisions: &seen.revisions, target: &job.target, approve, options };
    match d.apply(sql, work).await {
        Ok(done) if done.applied.is_empty() && done.adopted == 0 && done.built.is_empty() && done.steps.is_empty() => {
            report.push_str("\nNo pending changes");
        }
        Ok(done) => {
            if done.adopted > 0 {
                report.push_str(&format!("\nRecorded {} migration(s) that the database already had", done.adopted));
            }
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
fn generate<D: Database>(job: &Job<'_, D>, seen: &Seen) -> Result<String, Error> {
    let steps = job.d.plan(&seen.latest(), &job.target, &job.words.renames)?;
    if job.words.action == Action::Dev && steps.iter().any(|step| step.risk != Risk::Safe) {
        return Err(refused(job, &steps));
    }
    // No file is written for a change that would delete on a database without history.
    takeover::refuse(seen.recorded, &seen.live, &job.target, steps.iter())?;
    let name = if job.words.name.is_empty() { "models" } else { job.words.name.as_str() };
    let folder = job.call.migrations();
    let revision =
        history::append(&folder, &seen.revisions, name, job.target.clone(), job.words.renames.clone())?;
    Ok(format!("\nGenerated {:04}_{}\n{}", revision.body.version, revision.body.name, describe(&steps)))
}

/// `vector2 dev` never runs a step that a person has to read.
fn unsafe_is_refused<D: Database>(job: &Job<'_, D>, seen: &Seen) -> Result<(), Error> {
    let all: Vec<Step> = seen.changes(job.d)?
        .into_iter()
        .flat_map(|(_, steps)| steps)
        .collect();
    if all.iter().any(|step| step.risk != Risk::Safe) {
        return Err(refused(job, &all));
    }
    Ok(())
}

fn refused<D: Database>(job: &Job<'_, D>, steps: &[Step]) -> Error {
    let at = job.call.at();
    Error::Plan(format!(
        "not done: these changes need a person.\n{}\nNothing was changed. Run: vector2 migrate {at} \
         (with --rename old=new for a column or table that was renamed)",
        describe(steps)
    ))
}
