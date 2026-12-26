//! The words that only read: `status`, `inspect` and `migrate --plan`.

use crate::apply::{as_pairs, pending, review, token};
use crate::error::Error;
use crate::plan::plan;
use crate::snapshot::{difference, same};
use crate::sql::Sql;
use crate::state::schema_after;
use crate::step::{Risk, Step, describe};
use crate::{DONE, WAITS};

use super::{Action, Job};

pub(super) async fn run<S: Sql>(sql: &mut S, job: &Job<'_>) -> Result<(i64, String), Error> {
    let seen = job.read(sql).await?;
    let mut text = seen.header(&job.call.flavor);
    text.push_str(&seen.still_open());
    if job.words.action == Action::Status {
        if let Some(drift) = seen.drift() {
            text.push_str("\nSchema drift from history:\n");
            text.push_str(&drift);
        }
        if same(&seen.live, &job.target) {
            text.push_str("\nModels match the database");
        } else {
            text.push_str("\nModel changes:\n");
            text.push_str(&difference(&seen.live, &job.target));
        }
        return Ok((DONE, text));
    }
    if let Some(drift) = seen.drift() {
        return Err(Error::Drift(format!("schema drift, the database differs from its history:\n{drift}")));
    }
    let changes = pending(job.d, &seen.revisions, seen.count)?;
    let pairs = as_pairs(&changes);
    if pairs.is_empty() {
        text.push_str("\nNo pending changes");
    } else {
        text.push('\n');
        text.push_str(&review(&pairs, job.options));
        if pairs.iter().flat_map(|(_, steps)| *steps).all(|step| step.risk == Risk::Safe) {
            text.push_str(&format!("\nEvery step is safe: vector2 migrate {} needs no approval", job.call.at()));
        } else {
            text.push_str(&format!(
                "\nReview for {}, then run:\n  vector2 migrate --approve {} {}",
                job.call.flavor,
                token("migrate", &pairs),
                job.call.at()
            ));
        }
    }
    if seen.unrecorded(&job.target) {
        text.push_str("\nModels have changes that no revision records: run vector2 db generate in dev");
    }
    Ok((DONE, text))
}

/// What `migrate` would meet, without writing a file or a row. `3` when it would
/// need a yes; the text then has the command.
pub(super) async fn preview<S: Sql>(sql: &mut S, job: &Job<'_>) -> Result<(i64, String), Error> {
    let seen = job.read(sql).await?;
    if let Some(drift) = seen.drift() {
        return Ok((WAITS, format!("schema drift, the database differs from its history:\n{drift}")));
    }
    let changes = pending(job.d, &seen.revisions, seen.count)?;
    let mut steps: Vec<Step> = changes.iter().flat_map(|(_, steps)| steps.clone()).collect();
    let unrecorded = seen.unrecorded(&job.target);
    if unrecorded && job.call.flavor == "dev" {
        let latest = schema_after(&seen.revisions, seen.revisions.len());
        steps.extend(plan(job.d, &latest, &job.target, &job.words.renames)?);
    }
    if steps.iter().all(|step| step.risk == Risk::Safe) {
        return Ok((DONE, format!("{}\nNothing here needs an approval", seen.header(&job.call.flavor))));
    }
    // A digest covers files that are written already, not ones that are still to be.
    let approve = if unrecorded {
        String::new()
    } else {
        format!(" --approve {}", token("migrate", &as_pairs(&changes)))
    };
    Ok((
        WAITS,
        format!(
            "{}\n{}\nNeeds a yes:\n  vector2 migrate{approve} {}",
            seen.header(&job.call.flavor),
            describe(&steps),
            job.call.at()
        ),
    ))
}
