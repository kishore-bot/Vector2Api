//! One block of an export or of an erase. A cursor is `source:c0.c1...`: the page
//! cursor of each level of the source, empty at its start.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::value::RawValue;
use v2_sdk::{Error, Reply};

use crate::datum::Datum;
use crate::driver::Driver;
use crate::model::{Kind, Model};
use crate::person::marks::Mode;
use crate::person::{Level, Person, Source};
use crate::person_wire::{Ask, Part, Removed, erase_reply, export_reply};
use crate::reply::Out;

/// The user id or the tenant in the kind of a column; None when it cannot be one,
/// so no row holds it.
pub(super) fn typed(kind: Kind, value: &str) -> Option<Datum> {
    match kind {
        Kind::Int => value.parse::<i64>().ok().filter(|number| number.to_string() == value).map(Datum::Int),
        Kind::Uuid => {
            let form = value.len() == 36
                && value.bytes().enumerate().all(|(at, byte)| match at {
                    8 | 13 | 18 | 23 => byte == b'-',
                    _ => byte.is_ascii_hexdigit(),
                });
            form.then(|| Datum::Text(value.to_ascii_lowercase().into()))
        }
        _ => Some(Datum::Text(value.into())),
    }
}

#[derive(Deserialize)]
struct PageReply {
    items: Vec<Box<RawValue>>,
    next: Option<String>,
}

fn odd() -> Error {
    Error::failed("E_INTERNAL", "a person page came back in another form")
}

fn same(found: Option<&serde_json::Value>, wanted: &Datum) -> bool {
    match (found, wanted) {
        (Some(found), Datum::Int(number)) => found.as_i64() == Some(*number),
        (Some(found), Datum::Text(text)) => found.as_str() == Some(&**text),
        _ => false,
    }
}

/// The rows of one level that are exactly of this tenant and of these parents.
struct Rows {
    texts: Vec<String>,
    keys: Vec<Datum>,
    next: Option<String>,
}

/// Rows that were found, with what named them.
struct Found {
    rows: Rows,
    named: Arc<[Datum]>,
    user: Datum,
    nexts: Vec<Option<String>>,
}

/// Moves to the block after: the deepest level that has one, the levels below it
/// from their start. False when nothing is left.
fn advance(cursors: &mut [String], nexts: &[Option<String>]) -> bool {
    for (level, next) in nexts.iter().enumerate().rev() {
        if let Some(next) = next {
            cursors[level].clone_from(next);
            cursors[level + 1..].iter_mut().for_each(String::clear);
            return true;
        }
    }
    false
}

/// `(source, cursors)` of a cursor.
pub(super) fn place(after: Option<&str>, sources: &[usize]) -> Result<(usize, Vec<String>), Error> {
    let wrong = || Error::refused("E_VALIDATION", "this cursor is not from the block before");
    let Some(after) = after else {
        return Ok((0, vec![String::new(); sources.first().copied().unwrap_or(0)]));
    };
    let (at, rest) = after.split_once(':').ok_or_else(wrong)?;
    let at: usize = at.parse().map_err(|_| wrong())?;
    let levels = *sources.get(at).ok_or_else(wrong)?;
    if rest.is_empty() {
        return Ok((at, vec![String::new(); levels]));
    }
    let cursors: Vec<String> = rest.split('.').map(str::to_owned).collect();
    if cursors.len() != levels {
        return Err(wrong());
    }
    Ok((at, cursors))
}

impl<D: Driver> Person<D> {
    async fn run(&self, plan: usize, model: &Model, tenant: &str, args: &[Datum]) -> Result<Vec<u8>, Error> {
        let tenant = match model.tenant {
            Some(field) => typed(model.field(field).kind, tenant),
            None => None,
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_micros());
        let now = i64::try_from(now).unwrap_or(i64::MAX);
        match self.db.run(plan, None, tenant, now, args, true).await? {
            Out::Json(bytes) => Ok(bytes),
            Out::Cells(_) => Err(odd()),
        }
    }

    /// One page of a level, compared again here: some databases compare without
    /// case, and a row of another tenant or user is never taken.
    async fn page(&self, level: &Level, tenant: &str, named: &Arc<[Datum]>, cursor: &str) -> Result<Rows, Error> {
        let model = self.db.catalog().model(level.model);
        let empty = Rows { texts: Vec::new(), keys: Vec::new(), next: None };
        let tenant_value = match model.tenant {
            Some(field) => match typed(model.field(field).kind, tenant) {
                Some(value) => Some((field, value)),
                None => return Ok(empty),
            },
            None => None,
        };
        let cursor = if cursor.is_empty() { Datum::Null } else { Datum::Text(cursor.into()) };
        let args = [Datum::List(Arc::clone(named)), cursor];
        let bytes = self.run(level.page, model, tenant, &args).await?;
        let reply: PageReply = serde_json::from_slice(&bytes).map_err(|_| odd())?;
        let mut rows = Rows { next: reply.next, ..empty };
        // A page holds at most 200 rows and as many parents: looked up by text.
        let wanted: HashSet<String> = named.iter().map(|one| format!("{one:?}")).collect();
        for raw in reply.items {
            let row: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(raw.get()).map_err(|_| odd())?;
            if let Some((field, value)) = &tenant_value
                && !same(row.get(&*model.field(*field).name), value)
            {
                continue;
            }
            let holder = match row.get(&*model.field(level.field).name) {
                Some(serde_json::Value::String(text)) => Datum::Text(text.as_str().into()),
                Some(number) => number.as_i64().map_or(Datum::Null, Datum::Int),
                None => Datum::Null,
            };
            if !wanted.contains(&format!("{holder:?}")) {
                continue;
            }
            let key = match row.get(&*model.field(model.key).name) {
                Some(serde_json::Value::String(text)) => Datum::Text(text.as_str().into()),
                Some(number) => Datum::Int(number.as_i64().ok_or_else(odd)?),
                None => return Err(odd()),
            };
            rows.keys.push(key);
            rows.texts.push(raw.get().to_owned());
        }
        Ok(rows)
    }

    /// The next rows of a source at or after `cursors`, level by level.
    async fn find(&self, source: &Source, ask: &Ask, cursors: &mut [String]) -> Result<Option<Found>, Error> {
        let Some(first) = source.path.first() else { return Ok(None) };
        let kind = self.db.catalog().model(first.model).field(first.field).kind;
        let Some(user) = typed(kind, &ask.user) else { return Ok(None) };
        loop {
            let mut named: Arc<[Datum]> = Arc::from([user.clone()]);
            let mut nexts = Vec::with_capacity(source.path.len());
            let mut found = None;
            for (at, level) in source.path.iter().enumerate() {
                let mut rows = self.page(level, &ask.tenant, &named, &cursors[at]).await?;
                nexts.push(rows.next.take());
                if rows.keys.is_empty() {
                    break;
                }
                if at + 1 == source.path.len() {
                    found = Some(rows);
                } else {
                    named = rows.keys.into();
                }
            }
            if let Some(rows) = found {
                return Ok(Some(Found { rows, named, user, nexts }));
            }
            if !advance(cursors, &nexts) {
                return Ok(None);
            }
        }
    }

    /// The levels of each source; the audit log is one more source after them.
    fn levels(&self) -> Vec<usize> {
        let log = self.log.as_ref().map(|_| 1);
        self.sources.iter().map(|source| source.path.len()).chain(log).collect()
    }

    /// The cursor at the start of the source after `at`.
    fn following(&self, at: usize) -> Option<String> {
        (at + 1 < self.sources.len() + usize::from(self.log.is_some())).then(|| format!("{}:", at + 1))
    }

    /// One block of an export.
    ///
    /// # Errors
    /// The cursor is wrong, or the database says no.
    pub async fn export(&self, ask: &Ask) -> Result<Reply, Error> {
        if self.sources.is_empty() && self.log.is_none() {
            return Ok(export_reply(Vec::new(), None));
        }
        let (at, mut cursors) = place(ask.after.as_deref(), &self.levels())?;
        if let Some(log) = self.log.as_ref().filter(|_| at == self.sources.len()) {
            return self.export_log(log, &ask.tenant, &ask.user, at, &cursors[0]).await;
        }
        let source = &self.sources[at];
        let (rows, next) = match self.find(source, ask, &mut cursors).await? {
            Some(found) => {
                let more = advance(&mut cursors, &found.nexts);
                let next = if more { Some(format!("{at}:{}", cursors.join("."))) } else { self.following(at) };
                (found.rows.texts, next)
            }
            None => (Vec::new(), self.following(at)),
        };
        let part = Part { table: source.table.clone(), kept: source.kept.clone(), rows };
        Ok(export_reply(vec![part], next))
    }

    /// Removes or empties the first rows that are left, so a block that runs
    /// again after a crash finds only what is still there.
    ///
    /// # Errors
    /// The cursor is wrong, or the database says no.
    pub async fn erase(&self, ask: &Ask) -> Result<Reply, Error> {
        if self.sources.is_empty() && self.log.is_none() {
            return Ok(erase_reply(Vec::new(), None));
        }
        let (at, mut cursors) = place(ask.after.as_deref(), &self.levels())?;
        // Last: the rows are gone, and the log still holds what was in them.
        if let Some(log) = self.log.as_ref().filter(|_| at == self.sources.len()) {
            return self.erase_log(log, &ask.tenant, &ask.user).await;
        }
        let source = &self.sources[at];
        let done = |count, next| Ok(erase_reply(vec![Removed { table: source.table.clone(), count }], next));
        let Some(drop) = source.drop else { return done(0, self.following(at)) };
        // The last level is read from its start: what went before is gone.
        if let Some(last) = cursors.last_mut() {
            last.clear();
        }
        let Some(found) = self.find(source, ask, &mut cursors).await? else { return done(0, self.following(at)) };
        let Some(level) = source.path.last() else { return done(0, self.following(at)) };
        let model = self.db.catalog().model(level.model);
        let keys: Vec<Datum> = if source.mode == Mode::Blank {
            found.rows.keys
        } else {
            vec![Datum::List(found.rows.keys.into())]
        };
        let mut count = 0;
        for key in keys {
            let mut args = vec![key, Datum::List(Arc::clone(&found.named))];
            if source.path.len() > 1 {
                args.push(Datum::List(Arc::from([found.user.clone()])));
            }
            let bytes = self.run(drop, model, &ask.tenant, &args).await?;
            count += serde_json::from_slice::<i64>(&bytes).map_err(|_| odd())?;
        }
        if let Some(last) = cursors.last_mut() {
            last.clear();
        }
        done(count, Some(format!("{at}:{}", cursors.join("."))))
    }
}
