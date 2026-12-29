//! What the answer of `engine.work/1` means for the row of the job.
//!
//! A run that ran answers `[status, body]`: 2xx is done, else the body is the
//! error form of the app. A run that did not start is a refusal (`Err`). What is
//! no fault of the job costs no try. The body of a job is the code of the app, so
//! it may answer as if the app were stopping: after `FREE` such runs they count.

use serde_json::Value;
use v2_sdk::Error;

use crate::ids;
use crate::run::port::{Claimed, End};
use crate::settings::JobSettings;

/// The longest class and text of an error in a row.
const CLASS: usize = 128;
const TEXT: usize = 300;
/// Runs that ran and cost no try, before they count.
const FREE: i64 = 20;
/// What a run answers when the database or the service behind the app is down.
const DOWN: [&str; 3] = ["E_UNAVAILABLE", "E_POOL_TIMEOUT", "E_DATABASE_DOWN"];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Rules {
    pub(crate) lease: i64,
    pub(crate) retry_base: i64,
    pub(crate) retry_max: i64,
}

impl Rules {
    pub(crate) fn of(settings: &JobSettings) -> Self {
        Self { lease: settings.lease, retry_base: settings.retry_base, retry_max: settings.retry_max }
    }
}

/// Why the engine did not take the work. The runner waits before it asks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotTaken {
    /// Every seat is taken, or the app stops.
    Full,
    /// The roles of the app cannot be read now.
    Roles,
}

pub(crate) struct Judged {
    pub(crate) end: End,
    pub(crate) held: Option<NotTaken>,
}

/// The seconds before the next try: they double, with a random part so that jobs
/// that failed together do not come back together.
pub(crate) fn pause(rules: Rules, attempt: i64, random: f64) -> i64 {
    let doubled = rules.retry_base.saturating_mul(1_i64 << (attempt - 1).clamp(0, 30));
    let seconds = doubled.min(rules.retry_max) as f64 * (0.75 + 0.25 * random);
    (seconds.round() as i64).max(1)
}

fn cut(text: &str, most: usize) -> String {
    text.chars().filter(|c| *c != '\0').take(most).collect()
}

/// `(code, message)` of `{"error":{"code","message"}}` or of
/// `application/problem+json`.
fn error_of(status: i64, body: &[u8]) -> (String, String) {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = body.get("error").unwrap_or(&body);
    let text = |key: &str| error.get(key).and_then(Value::as_str);
    let code = text("code").map_or_else(|| "JobFailed".to_owned(), str::to_owned);
    let message = text("message").or_else(|| text("detail"));
    (code, message.map_or_else(|| format!("the run answered {status}"), str::to_owned))
}

fn failed(job: &Claimed, rules: Rules, class: &str, text: &str) -> End {
    let (class, text) = (cut(class, CLASS), cut(text, TEXT));
    if job.left > 0 {
        let after = pause(rules, job.tries - job.left, ids::fraction());
        End::Again { after, back: false, unran: false, error: Some((class, text)) }
    } else {
        End::Dead { class, text }
    }
}

/// Back into the queue without a try, while the job has free runs left.
fn given_back(job: &Claimed, rules: Rules, after: i64, class: &str, text: &str) -> End {
    // Claims that cost no try, this one among them.
    let free = job.attempt - (job.tries - job.left);
    if free >= FREE {
        return failed(job, rules, class, text);
    }
    End::Again { after, back: true, unran: false, error: Some((cut(class, CLASS), cut(text, TEXT))) }
}

pub(crate) fn judge(result: Result<(i64, Vec<u8>), Error>, job: &Claimed, rules: Rules) -> Judged {
    let ran = |end| Judged { end, held: None };
    // Nothing ran, so the job comes back soon without a try.
    let waits = |why| Judged { end: End::Again { after: 1, back: true, unran: true, error: None }, held: Some(why) };
    let error = match result {
        Ok((200..=299, _)) => return ran(End::Done),
        Ok((status, body)) => {
            let (code, message) = error_of(status, &body);
            if status == 503 && DOWN.contains(&code.as_str()) {
                let after = pause(rules, job.attempt - (job.tries - job.left) + 1, ids::fraction());
                return ran(given_back(job, rules, after, &code, &message));
            }
            return ran(failed(job, rules, &code, &message));
        }
        Err(error) => error,
    };
    match error.code() {
        "timeout" => ran(failed(job, rules, "DeadlineExceeded", "the try took longer than its deadline")),
        // The app is stopping, or the method cancelled itself.
        "E_CANCELLED" | "cancelled" => ran(given_back(job, rules, 1, "Cancelled", "the run was cancelled")),
        // Every seat is taken, or the app stops: nothing ran, so it is free.
        "E_UNAVAILABLE" | "unavailable" | "no_answer" => waits(NotTaken::Full),
        "E_ROLES_UNREAD" => waits(NotTaken::Roles),
        // It never gets better.
        "E_VALIDATION" | "E_FORBIDDEN" | "E_NOT_FOUND" => {
            ran(End::Dead { class: cut(error.code(), CLASS), text: cut(error.message(), TEXT) })
        }
        code => ran(failed(job, rules, code, "the engine could not run the job")),
    }
}

#[cfg(test)]
mod tests;
