//! `vector2 db audit list|verify`: the operator reads the audit log and checks
//! its chains. Only reads; PostgreSQL only.

use v2_db::audit;

use crate::error::Error;
use crate::sql::Sql;
use crate::state::{exec, yes};
use crate::{DONE, WAITS};

use super::words::Words;

const NONE: &str = "this database has no audit log: mark a model with audit=True and run vector2 migrate";

/// The log of this database, or the text that says there is none.
async fn present<S: Sql>(sql: &mut S) -> Result<bool, Error> {
    Ok(yes(&exec(sql, audit::PRESENT, &[]).await?))
}

pub(super) async fn run<S: Sql>(sql: &mut S, words: &Words) -> Result<(i64, String), Error> {
    if !present(sql).await? {
        return Ok((WAITS, NONE.into()));
    }
    let get = |name: &str| words.filters.get(name).cloned().unwrap_or_default();
    if words.name == "verify" {
        let rows = exec(sql, &audit::verify(), &[get("tenant")]).await?;
        return Ok(verified(rows));
    }
    let limit = match get("limit") {
        limit if limit.is_empty() => "100".into(),
        limit => limit,
    };
    let args = [get("tenant"), get("model"), get("key"), get("since"), get("until"), limit];
    let rows = exec(sql, audit::LIST, &args).await?;
    let lines: Vec<String> = rows.into_iter().map(|row| row.join("\t")).collect();
    let text = if lines.is_empty() { "no entries".into() } else { lines.join("\n") };
    Ok((DONE, text))
}

/// `[tenant, seq, what is wrong]`; an empty text is the head of a chain that holds.
fn verified(rows: Vec<Vec<String>>) -> (i64, String) {
    let mut broken = Vec::new();
    let mut good = Vec::new();
    for row in &rows {
        let [tenant, seq, wrong] = row.as_slice() else { continue };
        if wrong.is_empty() {
            good.push(format!("tenant {tenant}: {seq} entries"));
        } else {
            broken.push(format!("tenant {tenant}, entry {seq}: {wrong}"));
        }
    }
    if broken.is_empty() {
        good.push("every chain holds".into());
        (DONE, good.join("\n"))
    } else {
        broken.push("the audit log was changed outside the app".into());
        (WAITS, broken.join("\n"))
    }
}
