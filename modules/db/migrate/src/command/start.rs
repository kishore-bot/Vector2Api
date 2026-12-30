//! The look before `vector2 run`: two reads of the history, no change. With
//! `--migrate` or `migrate = "start"` it applies the safe steps of the files first.

use crate::database::{Database, Work};
use crate::error::Error;
use crate::history::Revision;
use crate::snapshot::same;
use crate::sql::Sql;
use crate::state::{History, changed, history, schema_after};
use crate::{DONE, WAITS, WARNS};

use super::Job;

pub(super) async fn run<S: Sql, D: Database>(sql: &mut S, job: &Job<'_, D>) -> Result<(i64, String), Error> {
    let revisions = job.revisions()?;
    let count = match history(job.d, sql, &revisions).await? {
        History::Known(count) => count,
        History::Ahead(extra) => return Ok(ahead(extra)),
        History::Changed(version) => return Err(Error::History(changed(version))),
    };
    let open = job.d.open_indexes(sql).await?;
    let call = job.call;
    if !same(&schema_after(&revisions, revisions.len()), &job.target) {
        return Err(Error::Plan(format!(
            "the models have changes that no file in migrations/ records. Run in dev: \
             vector2 db generate --database {}, then commit the file",
            if call.entry.is_empty() { "db" } else { &call.entry }
        )));
    }
    let steps = job.d.module_steps(sql, &job.options.module_steps).await?;
    if count == revisions.len() && open.is_empty() && steps.is_empty() {
        // Every file here is applied, so what stopped half way is of a newer release:
        // these files cannot end it, and it is not less there than one that ended.
        return Ok(match job.d.unfinished(sql).await? {
            true => (WARNS, stopped()),
            false => (DONE, String::new()),
        });
    }
    if !(job.words.apply || job.options.at_start) {
        let steps: Vec<String> = steps.iter().map(|step| format!("module step {}/{}", step.owner, step.name)).collect();
        return Ok((WAITS, behind(job, &revisions, count, open.len(), steps)));
    }
    migrate(sql, job, &revisions).await
}

async fn migrate<S: Sql, D: Database>(
    sql: &mut S,
    job: &Job<'_, D>,
    revisions: &[Revision],
) -> Result<(i64, String), Error> {
    job.d.lock(sql, job.options.wait).await?;
    let work = Work { revisions, target: &job.target, approve: None, options: job.options };
    let result = job.d.apply(sql, work).await;
    let ended = job.d.unlock(sql, result.is_ok()).await;
    match result.and_then(|done| ended.map(|()| done)) {
        Ok(done) if done.applied.is_empty() && done.adopted == 0 && done.built.is_empty() && done.steps.is_empty() => {
            Ok((DONE, "up to date".into()))
        }
        Ok(done) => {
            let mut lines: Vec<String> = done.built.iter().map(|name| format!("built index {name}")).collect();
            lines.extend(done.steps.iter().map(|name| format!("applied {name}")));
            if done.adopted > 0 {
                lines.push(format!("recorded {} migration(s) that the database already had", done.adopted));
            }
            if !done.applied.is_empty() {
                lines.push(format!("applied {} migration(s)", done.applied.len()));
            }
            Ok((DONE, lines.join("\n")))
        }
        Err(Error::Approval { token, review }) => Ok((
            WAITS,
            format!(
                "{review}\nNot started: only safe steps are applied at a start, and nothing was \
                 changed. Read the plan, then run:\n  vector2 migrate --approve {token} {}",
                job.call.at()
            ),
        )),
        // A newer version of the app may have migrated while this one waited.
        Err(error @ Error::History(_)) => match history(job.d, sql, revisions).await? {
            History::Ahead(extra) => Ok(ahead(extra)),
            _ => Err(error),
        },
        Err(error) => Err(error),
    }
}

fn stopped() -> String {
    "warning: a migration of a newer version of the app began on this database and did not end. \
     The files here are older and all applied. Starting. The newer version goes on with it: \
     repair what it named, then run vector2 migrate with its files"
        .into()
}

fn ahead(extra: usize) -> (i64, String) {
    (
        WARNS,
        format!(
            "warning: the database has {extra} migration(s) more than these files: an older version \
             of the app, or a rollback of it. Starting"
        ),
    )
}

fn behind<D: Database>(job: &Job<'_, D>, revisions: &[Revision], count: usize, open: usize, steps: Vec<String>) -> String {
    let mut missing: Vec<String> = revisions[count..]
        .iter()
        .map(|revision| format!("{:04}_{}", revision.body.version, revision.body.name))
        .collect();
    if open > 0 {
        missing.push(format!("{open} index(es) of an applied one"));
    }
    missing.extend(steps);
    format!(
        "the database is behind. Missing: {}. Run: vector2 migrate {}",
        missing.join(", "),
        job.call.at()
    )
}
