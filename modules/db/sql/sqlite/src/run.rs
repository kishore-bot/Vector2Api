//! Runs the statements of a prepared `Op` on one connection, in order. The roles
//! and repeats of the script decide what each statement does: an owner check stops
//! the run, keys feed later statements, and a repeated statement runs once for each
//! place of its lists (one by one, or in blocks).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, params_from_iter};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_sql::{Arg, NewKeys, Repeat, Role, Statement};

use crate::bind;
use crate::fault;
use crate::prepare::{Plan, Step, list_slot, number, writes};
use crate::rows::SqliteRows;

/// Where one run of a statement is: no place, one place, or a block of places.
#[derive(Clone, Debug)]
enum Span {
    Once,
    Place(usize),
    Block(Range<usize>),
}

/// What one statement returned.
struct Answer {
    rows: Vec<Vec<Value>>,
    changed: u64,
    last_rowid: i64,
}

/// The state of one `Op` while its statements run.
struct Run<'a> {
    plan: &'a Plan,
    values: &'a [Datum],
    /// Keys from the last `Keys` or `Insert` step, in the order of the places.
    keys: Vec<Value>,
    rows: Vec<Vec<Value>>,
    /// The kinds of the rows, from the first statement that returned rows.
    kinds: Option<Arc<[Kind]>>,
    changed: u64,
    /// Where the next block of a run of block statements starts.
    cursor: usize,
    /// The step before was an insert: the keys of the next one are added to its keys.
    inserting: bool,
    /// The `Find` of a `put` saw its row.
    found: bool,
    /// The `AddNew` of a `put` added its row.
    added: bool,
    /// The list that gives the key order, with its kind, for `sort_by_key`.
    key_list: Option<(u16, Kind)>,
}

/// Runs every statement of the plan. The answer holds the rows of the read
/// statements, or the number of changed rows when nothing comes back.
///
/// # Errors
/// A statement fails, or an owner is missing. The first failure in order stops it.
pub(crate) fn run(db: &Connection, plan: &Plan, values: &[Datum]) -> Result<SqliteRows, Fault> {
    let mut run = Run {
        plan,
        values,
        keys: Vec::new(),
        rows: Vec::new(),
        kinds: None,
        changed: 0,
        cursor: 0,
        inserting: false,
        found: false,
        added: false,
        key_list: None,
    };
    for step in &plan.steps {
        // A `put` adds only what it did not find, and changes only what it found.
        // SQLite has one writer, so no other row can come in between.
        match step.statement.role {
            Role::AddNew if run.found => continue,
            Role::ChangeFound if !run.found => continue,
            _ => run.step(db, step)?,
        }
    }
    Ok(run.finish())
}

impl<'a> Run<'a> {
    fn step(&mut self, db: &Connection, step: &Step) -> Result<(), Fault> {
        let statement = &step.statement;
        let insert = matches!(statement.role, Role::Insert { .. });
        if statement.role == Role::Keys || (insert && !self.inserting) {
            self.keys.clear();
        }
        self.inserting = insert;
        match statement.repeat {
            Repeat::Once => {
                self.cursor = 0;
                self.exec(db, step, &Span::Once)
            }
            Repeat::Each => {
                self.cursor = 0;
                for place in 0..self.places(statement)? {
                    self.exec(db, step, &Span::Place(place))?;
                }
                Ok(())
            }
            Repeat::Block { rows } => {
                let size = usize::from(rows.max(1));
                let total = self.places(statement)?;
                while self.cursor + size <= total {
                    let block = self.cursor..self.cursor + size;
                    self.cursor += size;
                    self.exec(db, step, &Span::Block(block))?;
                }
                Ok(())
            }
        }
    }

    /// The number of places: the length of the list that the statement names.
    fn places(&self, statement: &Statement) -> Result<usize, Fault> {
        let slot = list_slot(&statement.args)
            .ok_or_else(|| Fault::Broken("a repeated statement names no list".into()))?;
        match self.values.get(usize::from(slot)) {
            Some(Datum::List(items)) => Ok(items.len()),
            _ => Err(Fault::Broken(format!("slot {slot} is not a list"))),
        }
    }

    fn exec(&mut self, db: &Connection, step: &Step, span: &Span) -> Result<(), Fault> {
        let statement = &step.statement;
        let args = self.args(statement, span)?;
        let answer = execute(db, statement, &args).map_err(|error| fault::statement(&error, &self.plan.names))?;
        self.after(step, span, answer)
    }

    /// What a statement does with its answer, by its role.
    fn after(&mut self, step: &Step, span: &Span, answer: Answer) -> Result<(), Fault> {
        let statement = &step.statement;
        match statement.role {
            Role::Owner { field } => {
                // One row with one count: more than 0 means a row the write points to is missing.
                let missing = answer.rows.first().and_then(|cells| cells.first()).and_then(number).unwrap_or(0);
                if missing > 0 {
                    return Err(Fault::Missing { field: self.plan.names.field(field) });
                }
            }
            Role::Keys => {
                for cells in answer.rows {
                    self.keys.extend(cells.into_iter().next());
                }
            }
            Role::Insert { keys } => {
                self.changed += answer.changed;
                self.keys_of_insert(keys, span, answer.last_rowid)?;
                self.keep_rows(step, answer.rows);
            }
            Role::Write => {
                self.changed += answer.changed;
                if !statement.columns.is_empty() {
                    self.keep_rows(step, answer.rows);
                }
            }
            Role::Find => self.found = !answer.rows.is_empty(),
            Role::AddNew => {
                self.added = true;
                self.changed += answer.changed;
            }
            Role::ChangeFound => self.changed += answer.changed,
            Role::Read => self.keep_rows(step, answer.rows),
        }
        Ok(())
    }

    /// The keys that an insert gives, in the order of its places.
    fn keys_of_insert(&mut self, keys: NewKeys, span: &Span, last: i64) -> Result<(), Fault> {
        match keys {
            NewKeys::Unused => {}
            NewKeys::Counted => match span {
                // One statement adds the block in order, so its keys end at the last rowid.
                Span::Block(block) => {
                    let count = i64::try_from(block.len()).unwrap_or(i64::MAX);
                    for offset in 0..count {
                        self.keys.push(Value::Integer(last - (count - 1 - offset)));
                    }
                }
                _ => self.keys.push(Value::Integer(last)),
            },
            NewKeys::Slot(slot) => {
                let items = self.items_of(slot, span)?;
                for item in items {
                    self.keys.push(bind::key_of(item)?);
                }
            }
        }
        Ok(())
    }

    /// Rows of a statement that returns them: they are the rows of the `Op`.
    fn keep_rows(&mut self, step: &Step, rows: Vec<Vec<Value>>) {
        // A read may have no column (`SELECT 1`): its rows still count.
        if step.statement.columns.is_empty() && rows.is_empty() {
            return;
        }
        if self.kinds.is_none() {
            self.kinds = Some(Arc::clone(&step.kinds));
        }
        if self.key_list.is_none() && self.plan.sort_by_key.is_some() {
            self.key_list = list_of(&step.statement);
        }
        self.rows.extend(rows);
    }

    /// The items a span covers in one list slot.
    fn items_of(&self, slot: u16, span: &Span) -> Result<Vec<&'a Datum>, Fault> {
        let items = match self.values.get(usize::from(slot)) {
            Some(Datum::List(items)) => items,
            Some(single) => return Ok(vec![single]),
            None => return Err(Fault::Broken(format!("slot {slot} is not in the arguments"))),
        };
        let range = match span {
            Span::Once => 0..items.len(),
            Span::Place(place) => *place..*place + 1,
            Span::Block(block) => block.clone(),
        };
        range
            .map(|place| items.get(place).ok_or_else(|| Fault::Broken(format!("place {place} is outside slot {slot}"))))
            .collect()
    }

    /// The values of the statement in its span, in the order of the placeholders.
    fn args(&self, statement: &Statement, span: &Span) -> Result<Vec<Value>, Fault> {
        let mut out = Vec::with_capacity(statement.args.len());
        match span {
            Span::Block(block) => {
                for place in block.clone() {
                    self.args_at(statement, Some(place), &mut out)?;
                }
            }
            Span::Place(place) => self.args_at(statement, Some(*place), &mut out)?,
            Span::Once => self.args_at(statement, None, &mut out)?,
        }
        Ok(out)
    }

    fn args_at(&self, statement: &Statement, place: Option<usize>, out: &mut Vec<Value>) -> Result<(), Fault> {
        for arg in &statement.args {
            match arg {
                Arg::Slot(slot, bind_as) => {
                    let datum = self
                        .values
                        .get(usize::from(*slot))
                        .ok_or_else(|| Fault::Broken(format!("slot {} is not in the arguments", *slot)))?;
                    out.push(if bind_as.list {
                        match datum {
                            Datum::List(items) => bind::list(items, bind_as.kind)?,
                            _ => return Err(Fault::Broken(format!("slot {} is not a list", *slot))),
                        }
                    } else {
                        bind::stored(datum, bind_as.kind)?
                    });
                }
                Arg::Item(slot, kind) => {
                    let place = place.ok_or_else(|| Fault::Broken("an item outside a repeated statement".into()))?;
                    let item = self.items_of(*slot, &Span::Place(place))?;
                    let datum = item.first().copied().ok_or_else(|| Fault::Broken("no item".into()))?;
                    out.push(bind::stored(datum, *kind)?);
                }
                Arg::Rows(pairs) => {
                    let mut lists: Vec<(&[Datum], Kind)> = Vec::with_capacity(pairs.len());
                    for (slot, kind) in pairs {
                        match self.values.get(usize::from(*slot)) {
                            Some(Datum::List(items)) => lists.push((&items[..], *kind)),
                            _ => return Err(Fault::Broken(format!("slot {} is not a list", *slot))),
                        }
                    }
                    let range = match place {
                        Some(place) => place..place + 1,
                        None => 0..lists.first().map_or(0, |(items, _)| items.len()),
                    };
                    out.push(bind::rows(&lists, range)?);
                }
                Arg::Keys(_) => out.push(bind::array(self.keys.iter())),
                Arg::Added => out.push(Value::Integer(i64::from(self.added))),
            }
        }
        Ok(())
    }

    fn finish(mut self) -> SqliteRows {
        if let Some(column) = self.plan.sort_by_key {
            self.sort_rows(usize::from(column));
        }
        let kinds = self.kinds.take().unwrap_or_else(|| Arc::from(Vec::new()));
        let count = if self.rows.is_empty() { self.changed } else { self.rows.len() as u64 };
        SqliteRows::new(self.rows, kinds, count)
    }

    /// Puts the rows in the order of their place in the key list: a list of the
    /// call, or else the keys that a `Keys` step read (a `take`). A key that is not
    /// there keeps its place at the end.
    fn sort_rows(&mut self, column: usize) {
        let keys: Vec<Option<String>> = match self.key_list {
            Some((slot, kind)) => {
                let Some(Datum::List(items)) = self.values.get(usize::from(slot)) else { return };
                items.iter().map(|item| bind::stored(item, kind).ok().as_ref().and_then(key_text)).collect()
            }
            None => self.keys.iter().map(key_text).collect(),
        };
        let mut place: HashMap<String, usize> = HashMap::with_capacity(keys.len());
        for (index, key) in keys.into_iter().enumerate() {
            if let Some(text) = key {
                place.entry(text).or_insert(index);
            }
        }
        self.rows.sort_by_key(|cells| {
            cells.get(column).and_then(key_text).and_then(|text| place.get(&text).copied()).unwrap_or(usize::MAX)
        });
    }
}

/// One statement with its values: rows when it returns them, the changed count
/// and the last rowid otherwise.
fn execute(db: &Connection, statement: &Statement, args: &[Value]) -> Result<Answer, rusqlite::Error> {
    let mut cached = db.prepare_cached(&statement.sql)?;
    // By what SQLite says, not by `columns`: `SELECT 1` has a row and no column for us.
    if cached.column_count() == 0 {
        let changed = cached.execute(params_from_iter(args.iter()))? as u64;
        drop(cached);
        return Ok(Answer { rows: Vec::new(), changed, last_rowid: db.last_insert_rowid() });
    }
    let width = statement.columns.len();
    let mut found = cached.query(params_from_iter(args.iter()))?;
    let mut rows = Vec::new();
    while let Some(row) = found.next()? {
        let mut cells = Vec::with_capacity(width);
        for column in 0..width {
            cells.push(owned(row.get_ref(column)?));
        }
        rows.push(cells);
    }
    drop(found);
    drop(cached);
    let changed = if writes(statement.role) { db.changes() } else { 0 };
    Ok(Answer { rows, changed, last_rowid: db.last_insert_rowid() })
}

/// A cell as an owned value. SQLite text is UTF-8 because it was bound as UTF-8, so
/// the copy is exact; the lossy form only guards against a file written by others.
fn owned(cell: ValueRef<'_>) -> Value {
    match cell {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => Value::Integer(number),
        ValueRef::Real(number) => Value::Real(number),
        ValueRef::Text(text) => Value::Text(String::from_utf8_lossy(text).into_owned()),
        ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
    }
}

/// A key as text, for matching: a number and a text never match.
fn key_text(value: &Value) -> Option<String> {
    match value {
        Value::Integer(number) => Some(format!("i{number}")),
        Value::Text(text) => Some(format!("t{text}")),
        _ => None,
    }
}

/// The list of a read statement that gives the key order: its first list argument.
fn list_of(statement: &Statement) -> Option<(u16, Kind)> {
    statement.args.iter().find_map(|arg| match arg {
        Arg::Item(slot, kind) => Some((*slot, *kind)),
        Arg::Rows(pairs) => pairs.first().map(|(slot, kind)| (*slot, *kind)),
        _ => None,
    })
}
