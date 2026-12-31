//! The walks over all places: counting for a plan, the digest of a plan, and the
//! run of a confirmed erase.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use aws_lc_rs::digest::{SHA256, digest};
use v2_sdk::Error;
use v2_userdata_contract::Ask;

use crate::people::People;
use crate::report::Report;

/// The most blocks of one place, so a method that never ends is found.
const MOST_BLOCKS: usize = 100_000;

/// The rows of one table that name the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Count {
    pub(crate) table: String,
    pub(crate) rows: i64,
    pub(crate) kept: String,
}

fn stuck(name: &str) -> Error {
    Error::failed("bad_answer", format!("{name} does not come to an end; give a new `next` with every block"))
}

/// Counts every table by walking the export. Nothing is kept of the rows.
pub(crate) async fn count(people: &impl People, tenant: &str, user: &str) -> Result<Vec<Count>, Error> {
    // With the reason in the key: a method of the app may be named as a table of a
    // module whose rows stay, and its own rows must still be seen.
    let mut found: BTreeMap<(String, String), i64> = BTreeMap::new();
    for (at, name) in people.names().iter().enumerate() {
        let mut ask = Ask { tenant: tenant.to_owned(), user: user.to_owned(), after: None };
        let mut blocks = 0;
        loop {
            let (parts, next) = people.export(at, &ask).await?;
            for part in parts {
                let rows = found.entry((part.table, part.kept)).or_insert(0);
                *rows += i64::try_from(part.rows.len()).unwrap_or(i64::MAX);
            }
            blocks += 1;
            match next {
                Some(next) if Some(&next) == ask.after.as_ref() || blocks >= MOST_BLOCKS => {
                    return Err(stuck(name));
                }
                Some(next) => ask.after = Some(next),
                None => break,
            }
        }
    }
    Ok(found.into_iter().map(|((table, kept), rows)| Count { table, rows, kept }).collect())
}

/// What a confirmation confirms: tenant, user and the rows that would go. Each
/// text goes with its length, so two plans cannot be written the same way.
pub(crate) fn plan_digest(tenant: &str, user: &str, counts: &[Count]) -> String {
    let mut text = format!("{}:{tenant}{}:{user}", tenant.len(), user.len());
    for one in counts.iter().filter(|one| one.kept.is_empty() && one.rows > 0) {
        // Writing into a String cannot fail.
        let _ = write!(text, "{}:{}{};", one.table.len(), one.table, one.rows);
    }
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, text.as_bytes()).as_ref() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Where the run of an erase stands. `place` is "" at the start.
#[derive(Clone, Debug, Default)]
pub(crate) struct Progress {
    pub(crate) place: String,
    pub(crate) after: Option<String>,
    pub(crate) report: Report,
}

/// Stores the progress of a run, and keeps the lease of its job.
pub(crate) trait Book {
    async fn save(&self, progress: &Progress) -> Result<(), Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ran {
    Done,
    /// `most` blocks were done and there is more: go on soon.
    More,
    /// Rows are left that cannot go now, such as a job that runs: again later.
    Later,
}

/// Runs a confirmed erase from where it stood, at most `most` blocks. Every block
/// removes what is still there, so running a block twice removes nothing twice.
/// The digest is not looked at again: a half-done erase has other counts.
pub(crate) async fn run(
    people: &impl People,
    book: &impl Book,
    tenant: &str,
    user: &str,
    progress: &mut Progress,
    most: usize,
) -> Result<Ran, Error> {
    let names = people.names();
    // A place that is gone (another set of modules now) starts over: that is safe.
    let start = names.iter().position(|name| *name == progress.place);
    if start.is_none() {
        progress.after = None;
    }
    let mut blocks = 0;
    for at in start.unwrap_or(0)..names.len() {
        progress.place.clone_from(&names[at]);
        loop {
            let ask = Ask { tenant: tenant.to_owned(), user: user.to_owned(), after: progress.after.clone() };
            let (removed, next) = people.erase(at, &ask).await?;
            progress.report.add(&removed);
            blocks += 1;
            let nothing = removed.iter().all(|one| one.count == 0);
            // Rows that cannot go now, such as a batch planned for next month, must not
            // hold back the other places. The last walk finds them.
            if nothing && next.is_some() && next == ask.after {
                break;
            }
            let Some(next) = next else { break };
            progress.after = Some(next);
            book.save(progress).await?;
            if blocks >= most {
                return Ok(Ran::More);
            }
        }
        progress.after = None;
        if let Some(following) = names.get(at + 1) {
            progress.place.clone_from(following);
            book.save(progress).await?;
        }
    }
    // The last walk: nothing that can be removed may be left.
    let left = count(people, tenant, user).await?;
    if left.iter().any(|one| one.kept.is_empty() && one.rows > 0) {
        progress.place = String::new();
        book.save(progress).await?;
        return Ok(Ran::Later);
    }
    Ok(Ran::Done)
}
