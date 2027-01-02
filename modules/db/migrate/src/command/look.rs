//! The words that only read: `status`, `inspect` and `migrate --plan`.

use crate::apply::{as_pairs, plan_token, review_all};
use crate::database::Database;
use crate::error::Error;
use crate::module_steps;
use crate::snapshot::{difference, same};
use crate::sql::Sql;
use crate::step::{Risk, Step, describe};
use crate::{DONE, WAITS};

use super::{Action, Job};

pub(super) async fn run<S: Sql, D: Database>(sql: &mut S, job: &Job<'_, D>) -> Result<(i64, String), Error> {
    let seen = job.read(sql).await?;
    let mut text = seen.header(&job.call.flavor);
    text.push_str(&seen.still_open());
    let steps = job.d.module_steps(sql, &job.options.module_steps).await?;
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
        if !steps.is_empty() {
            text.push_str("\nModule steps that are not applied:\n");
            text.push_str(&module_steps::describe(&steps));
        }
        return Ok((DONE, text));
    }
    if let Some(drift) = seen.drift() {
        return Err(Error::Drift(format!("schema drift, the database differs from its history:\n{drift}")));
    }
    let changes = seen.changes(job.d)?;
    let pairs = as_pairs(&changes);
    if pairs.is_empty() && steps.is_empty() {
        text.push_str("\nNo pending changes");
    } else {
        text.push('\n');
        text.push_str(&review_all(&pairs, &steps, job.options));
        let safe = pairs.iter().flat_map(|(_, steps)| *steps).all(|step| step.risk == Risk::Safe);
        if safe && (steps.is_empty() || job.options.steps_without_yes) {
            text.push_str(&format!("\nEvery step is safe: vector2 migrate {} needs no approval", job.call.at()));
        } else {
            text.push_str(&format!(
                "\nReview for {}, then run:\n  vector2 migrate --approve {} {}",
                job.call.flavor,
                plan_token(&pairs, &steps),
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
pub(super) async fn preview<S: Sql, D: Database>(sql: &mut S, job: &Job<'_, D>) -> Result<(i64, String), Error> {
    let seen = job.read(sql).await?;
    if let Some(drift) = seen.drift() {
        return Ok((WAITS, format!("schema drift, the database differs from its history:\n{drift}")));
    }
    let changes = match seen.changes(job.d) {
        Ok(changes) => changes,
        Err(Error::Plan(text)) => return Ok((WAITS, text)),
        Err(error) => return Err(error),
    };
    let mut steps: Vec<Step> = changes.iter().flat_map(|(_, steps)| steps.clone()).collect();
    let unrecorded = seen.unrecorded(&job.target);
    // Outside dev `migrate` refuses them, and no yes changes that.
    if unrecorded && job.call.flavor != "dev" {
        let header = seen.header(&job.call.flavor);
        return Ok((WAITS, format!("{header}\nModels have changes that no revision records: run vector2 db generate in dev")));
    }
    if unrecorded {
        steps.extend(job.d.plan(&seen.latest(), &job.target, &job.words.renames)?);
    }
    let modules = job.d.module_steps(sql, &job.options.module_steps).await?;
    let quiet = modules.is_empty() || job.options.steps_without_yes;
    if quiet && steps.iter().all(|step| step.risk == Risk::Safe) {
        let mut text = format!("{}\nNothing here needs an approval", seen.header(&job.call.flavor));
        if !modules.is_empty() {
            text.push('\n');
            text.push_str(&module_steps::describe(&modules));
        }
        return Ok((DONE, text));
    }
    // A digest covers files that are written already, not ones that are still to be.
    let approve = if unrecorded {
        String::new()
    } else {
        format!(" --approve {}", plan_token(&as_pairs(&changes), &modules))
    };
    Ok((
        WAITS,
        format!(
            "{}\n{}\nNeeds a yes:\n  vector2 migrate{approve} {}",
            seen.header(&job.call.flavor),
            [describe(&steps), module_steps::describe(&modules)].join("\n").trim(),
            job.call.at()
        ),
    ))
}
