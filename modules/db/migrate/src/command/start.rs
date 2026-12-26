//! The look before `vector2 run`: two reads of the history, no change. With
//! `--migrate` or `migrate = "start"` it applies the safe steps of the files first.

use v2_sql::Dialect;

use crate::apply;
use crate::error::Error;
use crate::history::Revision;
use crate::module_steps;
use crate::snapshot::same;
use crate::sql::Sql;
use crate::state::{History, changed, history, open_indexes, schema_after};
use crate::{DONE, WAITS, WARNS};

use super::Job;

pub(super) async fn run<S: Sql>(sql: &mut S, job: &Job<'_>) -> Result<(i64, String), Error> {
    let revisions = job.revisions()?;
    let count = match history(sql, &revisions).await? {
        History::Known(count) => count,
        History::Ahead(extra) => return Ok(ahead(extra)),
        History::Changed(version) => return Err(Error::History(changed(version))),
    };
    let open = open_indexes(sql).await?;
    let call = job.call;
    if !same(&schema_after(&revisions, revisions.len()), &job.target) {
        return Err(Error::Plan(format!(
            "the models have changes that no file in migrations/ records. Run in dev: \
             vector2 db generate --database {}, then commit the file",
            if call.entry.is_empty() { "db" } else { &call.entry }
        )));
    }
    let steps = module_steps::pending(sql, &job.options.module_steps).await?;
    if count == revisions.len() && open.is_empty() && steps.is_empty() {
        return Ok((DONE, String::new()));
    }
    if !(job.words.apply || job.options.at_start) {
        let steps: Vec<String> = steps.iter().map(|step| format!("module step {}/{}", step.owner, step.name)).collect();
        return Ok((WAITS, behind(job, &revisions, count, open.len(), steps)));
    }
    migrate(sql, job.d, job, &revisions).await
}

async fn migrate<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    job: &Job<'_>,
    revisions: &[Revision],
) -> Result<(i64, String), Error> {
    match apply::migrate(sql, d, revisions, &job.target, None, job.options).await {
        Ok(done) if done.applied.is_empty() && done.built.is_empty() && done.steps.is_empty() => {
            Ok((DONE, "up to date".into()))
        }
        Ok(done) => {
            let mut lines: Vec<String> = done.built.iter().map(|name| format!("built index {name}")).collect();
            lines.extend(done.steps.iter().map(|name| format!("applied {name}")));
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
        Err(error @ Error::History(_)) => match history(sql, revisions).await? {
            History::Ahead(extra) => Ok(ahead(extra)),
            _ => Err(error),
        },
        Err(error) => Err(error),
    }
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

fn behind(job: &Job<'_>, revisions: &[Revision], count: usize, open: usize, steps: Vec<String>) -> String {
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
