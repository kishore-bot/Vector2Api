//! Runs the statements of one `Op` in order, inside the transaction the caller
//! holds: each step by its role (owner check, keys, insert, write, read) and its
//! repeat (once, for each place, or in blocks of places).

use std::ops::Range;
use std::sync::Arc;

use mysql_async::Row;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_sql::{NewKeys, Repeat, Role};

use crate::args;
use crate::conn::{Answer, Conn};
use crate::keys;
use crate::prepare::{Prepared, Step};
use crate::rows::MyRows;
use crate::value;

/// What the steps of one run have produced so far.
#[derive(Default)]
struct Run {
    /// Changed or found rows of the writes, added up.
    count: u64,
    /// True once a write ran: then the count is the writes' and not the rows'.
    wrote: bool,
    /// The places of the lists that block statements have done.
    cursor: usize,
    /// The keys that later steps read: those of the last key read or insert.
    keys: Vec<Datum>,
    /// The step before was an insert, so the next one adds to its keys.
    inserting: bool,
    /// The `Find` of a `put` saw its row.
    found: bool,
    /// The `AddNew` of a `put` added its row.
    added: bool,
    /// `auto_increment_increment`, once it was asked for.
    step_by: Option<u64>,
    /// The rows of the last read.
    rows: Vec<Row>,
    kinds: Option<Arc<[Kind]>>,
}

impl Run {
    /// Before a step runs. Keys of an earlier step must never reach a later write:
    /// the ids of an owner lock would pick other rows. Inserts of one op (the
    /// block sizes) add up their keys.
    fn enter(&mut self, role: Role) {
        let insert = matches!(role, Role::Insert { .. });
        if role == Role::Keys || (insert && !self.inserting) {
            self.keys.clear();
        }
        self.inserting = insert;
    }
}

/// Runs every step of `op` on `conn`. The first error is the answer; the caller
/// decides what that does to the transaction.
///
/// # Errors
/// A step fails, an owner is missing, or the answer has not the form the op promises.
pub async fn run_steps(conn: &mut Conn, op: &Prepared, values: &[Datum]) -> Result<MyRows, Fault> {
    let mut run = Run::default();
    for (at, step) in op.steps.iter().enumerate() {
        // A `put` adds only what it did not find, and changes only what it found.
        match step.role {
            Role::AddNew if run.found => continue,
            Role::ChangeFound if !run.found => continue,
            _ => {}
        }
        let done = step_all(conn, op.keys_used, step, values, &mut run).await;
        match done {
            // Another worker added the row first (the server waited for its commit).
            // A duplicate key ends the statement only, so the transaction goes on. A
            // row that has the values of `on` is now the found one; no row means
            // that another unique rule, or another tenant's row, was in the way.
            Err(fault @ Fault::Taken { .. }) if step.role == Role::AddNew => {
                let Some(find) = op.steps[..at].iter().rfind(|step| step.role == Role::Find) else {
                    return Err(op.named(fault));
                };
                step_all(conn, op.keys_used, find, values, &mut run)
                    .await
                    .map_err(|fault| op.named(fault))?;
                if !run.found {
                    return Err(op.named(fault));
                }
            }
            done => done.map_err(|fault| op.named(fault))?,
        }
    }
    finish(op, run).map_err(|fault| op.named(fault))
}

/// One step, run as often as its repeat says.
async fn step_all(
    conn: &mut Conn,
    keys_used: bool,
    step: &Step,
    values: &[Datum],
    run: &mut Run,
) -> Result<(), Fault> {
    run.enter(step.role);
    if step.role == Role::Read {
        // The last read is the answer, so an earlier read's rows are dropped.
        run.rows.clear();
        run.kinds = Some(step.kinds.clone());
    }
    match step.repeat {
        Repeat::Once => {
            let mut params = Vec::with_capacity(step.args.len());
            args::push_one(step, values, &run.keys, None, run.added, &mut params)?;
            let answer = conn.exec(&step.sql, params).await?;
            take(conn, keys_used, step, values, run, answer, None).await?;
        }
        Repeat::Each => {
            for place in 0..args::places(step, values)? {
                let mut params = Vec::with_capacity(step.args.len());
                args::push_one(step, values, &run.keys, Some(place), run.added, &mut params)?;
                let answer = conn.exec(&step.sql, params).await?;
                take(conn, keys_used, step, values, run, answer, Some(place..place + 1)).await?;
            }
        }
        Repeat::Block { rows } => {
            let rows = usize::from(rows);
            if rows == 0 {
                return Err(Fault::Broken("a block has no rows".into()));
            }
            let places = args::places(step, values)?;
            // A block that does not fit is left to the next, smaller statement.
            while run.cursor + rows <= places {
                let start = run.cursor;
                let mut params = Vec::with_capacity(step.args.len() * rows);
                for row in 0..rows {
                    args::push_one(step, values, &run.keys, Some(start + row), run.added, &mut params)?;
                }
                let answer = conn.exec(&step.sql, params).await?;
                take(conn, keys_used, step, values, run, answer, Some(start..start + rows)).await?;
                run.cursor = start + rows;
            }
        }
    }
    Ok(())
}

/// Reads the answer of one run by the role of its step.
async fn take(
    conn: &mut Conn,
    keys_used: bool,
    step: &Step,
    values: &[Datum],
    run: &mut Run,
    answer: Answer,
    places: Option<Range<usize>>,
) -> Result<(), Fault> {
    match step.role {
        Role::Owner { .. } => {
            // One row with one number: how many written values point to nothing.
            let first = answer
                .rows
                .first()
                .and_then(|row| row.as_ref(0))
                .ok_or_else(|| Fault::Broken("the owner check gave no answer".into()))?;
            match value::datum(Kind::Int, first)? {
                Datum::Int(0) => {}
                Datum::Int(_) => return Err(Fault::Missing { field: step.owner.clone() }),
                _ => return Err(Fault::Broken("the owner check gave no number".into())),
            }
        }
        Role::Keys => {
            // No kind: the rows were only locked, and no step uses their keys.
            let Some(kind) = step.kinds.first().copied() else {
                return Ok(());
            };
            for row in &answer.rows {
                let cell = row.as_ref(0).ok_or_else(|| Fault::Broken("a key is missing".into()))?;
                run.keys.push(value::datum(kind, cell)?);
            }
        }
        Role::Insert { keys } => {
            run.wrote = true;
            run.count += answer.affected;
            match keys {
                NewKeys::Unused => {}
                NewKeys::Counted => {
                    if keys_used && answer.affected > 0 {
                        // One row needs no step: no extra trip for it.
                        let step_by = match run.step_by {
                            _ if answer.affected == 1 => 1,
                            Some(step) => step,
                            None => *run.step_by.insert(conn.increment().await?),
                        };
                        generated(answer.last_id, answer.affected, step_by, &mut run.keys)?;
                    }
                }
                NewKeys::Slot(slot) => {
                    if keys_used {
                        args::written_keys(values, slot, places, &mut run.keys)?;
                    }
                }
            }
        }
        Role::Write => {
            run.wrote = true;
            run.count += answer.affected;
        }
        // The rows of a `put` are those of its last read, so nothing is counted.
        Role::Find => run.found = !answer.rows.is_empty(),
        Role::AddNew => run.added = true,
        Role::ChangeFound => {}
        Role::Read => run.rows.extend(answer.rows),
    }
    Ok(())
}

/// The keys of rows that the server numbered: the first number of the statement,
/// then each one more by the step of the session (`auto_increment_increment`).
fn generated(first: u64, count: u64, step_by: u64, keys: &mut Vec<Datum>) -> Result<(), Fault> {
    if first == 0 {
        return Err(Fault::Broken("the insert gave no generated key".into()));
    }
    let overflow = || Fault::Broken("a generated key is too large".into());
    for index in 0..count {
        let key = index
            .checked_mul(step_by)
            .and_then(|offset| first.checked_add(offset))
            .ok_or_else(overflow)?;
        keys.push(Datum::Int(i64::try_from(key).map_err(|_| overflow())?));
    }
    Ok(())
}

/// The answer of the run: the rows, in the order of the keys if the script says so.
fn finish(op: &Prepared, run: Run) -> Result<MyRows, Fault> {
    let kinds: Arc<[Kind]> = run.kinds.clone().unwrap_or_else(|| Arc::from([]));
    let count = if run.wrote { run.count } else { run.rows.len() as u64 };
    let order = match op.sort_by_key {
        Some(column) if !run.rows.is_empty() && !run.keys.is_empty() => {
            let column = usize::from(column);
            let kind = *kinds
                .get(column)
                .ok_or_else(|| Fault::Broken("the key column is not in the answer".into()))?;
            let rows = &run.rows;
            Some(keys::order(&run.keys, rows.len(), kind, |row| {
                let cell = rows
                    .get(row)
                    .and_then(|found| found.as_ref(column))
                    .ok_or_else(|| Fault::Broken("a key cell is missing".into()))?;
                value::datum(kind, cell)
            })?)
        }
        _ => None,
    };
    Ok(MyRows {
        rows: run.rows,
        kinds,
        count,
        order,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_of_an_earlier_step_never_reach_a_later_one() {
        let mut run = Run::default();
        run.enter(Role::Keys);
        run.keys.push(Datum::Int(1)); // the owner that was locked
        run.enter(Role::Keys); // the rows to change
        assert!(run.keys.is_empty());
        run.keys.push(Datum::Int(2));
        run.enter(Role::Write);
        run.enter(Role::Read);
        assert_eq!(run.keys, vec![Datum::Int(2)]);
        run.enter(Role::Insert { keys: NewKeys::Counted });
        assert!(run.keys.is_empty());
        run.keys.push(Datum::Int(3));
        run.enter(Role::Insert { keys: NewKeys::Counted }); // the next block size
        assert_eq!(run.keys, vec![Datum::Int(3)]);
    }

    #[test]
    fn a_single_row_gives_its_written_key() {
        let mut keys = Vec::new();
        args::written_keys(&[Datum::Text("a".into())], 0, None, &mut keys).unwrap();
        assert_eq!(keys, vec![Datum::Text("a".into())]);
    }

    #[test]
    fn generated_keys_follow_the_step_of_the_session() {
        let mut keys = Vec::new();
        generated(5, 3, 2, &mut keys).unwrap();
        assert_eq!(keys, vec![Datum::Int(5), Datum::Int(7), Datum::Int(9)]);
        assert!(generated(0, 1, 1, &mut keys).is_err());
    }
}
