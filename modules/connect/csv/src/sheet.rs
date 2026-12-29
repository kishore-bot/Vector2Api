//! Reads the rows of a CSV file against its fields. A port of `read_csv` of 1.0.0:
//! the same rules, the same order of checks, the same messages.

use v2_sdk::Val;

use crate::kind;
use crate::records::{Broken, Record, Records};
use crate::spec::{Field, Limits};

/// A bad line, or one bad cell of it. `field` is empty for the whole line.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LineError {
    pub(crate) line: usize,
    pub(crate) field: String,
    pub(crate) message: String,
}

/// What a read gives: the good rows, the errors, and how many lines were bad.
#[derive(Debug, Default)]
pub(crate) struct Sheet {
    good: Vec<Val>,
    errors: Vec<LineError>,
    bad_lines: usize,
}

impl Sheet {
    /// `[good, errors, bad_lines]`: a list of rows, a list of `[line, field, message]`, a number.
    pub(crate) fn into_val(self) -> Val {
        let errors = self.errors.into_iter().map(|error| {
            let line = i64::try_from(error.line).unwrap_or(i64::MAX);
            Val::list([Val::Int(line), Val::from(error.field), Val::from(error.message)])
        });
        let bad_lines = i64::try_from(self.bad_lines).unwrap_or(i64::MAX);
        Val::list([Val::list(self.good), Val::list(errors), Val::Int(bad_lines)])
    }
}

/// Reads a whole file. A file that cannot be taken at all gives its errors.
pub(crate) fn read(data: &[u8], fields: &[Field], limits: Limits, delimiter: char) -> Result<Sheet, Vec<LineError>> {
    let text = decode(data, limits.max_bytes)?;
    let mut records = Records::new(text, delimiter);
    let columns = match take_record(&mut records)? {
        Some(record) => header(&record, fields, limits)?,
        None => return Err(vec![whole(1, "the file is empty")]),
    };
    let mut sheet = Sheet::default();
    let mut count = 0_usize;
    while let Some(record) = take_record(&mut records)? {
        if count >= limits.max_rows {
            let message = format!("a file has at most {} rows", limits.max_rows);
            return Err(vec![whole(record.line, &message)]);
        }
        count += 1;
        match row(&record.cells, &columns, fields, limits) {
            Ok(values) => sheet.good.push(Val::List(values)),
            Err(problems) => {
                sheet.bad_lines += 1;
                let room = limits.max_errors.saturating_sub(sheet.errors.len());
                for (field, message) in problems.into_iter().take(room) {
                    sheet.errors.push(LineError { line: record.line, field, message });
                }
            }
        }
    }
    Ok(sheet)
}

fn take_record(records: &mut Records<'_>) -> Result<Option<Record>, Vec<LineError>> {
    match records.next_record() {
        None => Ok(None),
        Some(Ok(record)) => Ok(Some(record)),
        Some(Err(Broken { line, message })) => Err(vec![whole(line, &format!("the CSV is broken: {message}"))]),
    }
}

/// The bytes must be UTF-8, with an optional byte order mark. Gives the text.
fn decode(data: &[u8], max_bytes: usize) -> Result<&str, Vec<LineError>> {
    if data.len() > max_bytes {
        return Err(vec![whole(0, &format!("a file has at most {max_bytes} bytes"))]);
    }
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(data);
    std::str::from_utf8(data).map_err(|error| {
        let before = &data[..error.valid_up_to()];
        let line = before.iter().filter(|byte| **byte == b'\n').count() + 1;
        vec![whole(line, "the file is not UTF-8")]
    })
}

/// The first line names the columns. Gives the field of each column.
fn header(record: &Record, fields: &[Field], limits: Limits) -> Result<Vec<usize>, Vec<LineError>> {
    let (line, names) = (record.line, &record.cells);
    if names.len() > limits.max_columns {
        let message = format!("a file has at most {} columns", limits.max_columns);
        return Err(vec![whole(line, &message)]);
    }
    let mut wrong = Vec::new();
    let mut columns = Vec::with_capacity(names.len());
    for name in names {
        match fields.iter().position(|field| field.name == *name) {
            Some(index) => columns.push(index),
            None => {
                let shown: String = name.chars().take(64).collect();
                wrong.push(LineError { line, field: shown, message: "there is no such column".to_owned() });
            }
        }
    }
    for field in fields {
        if names.iter().filter(|name| **name == field.name).count() > 1 {
            wrong.push(problem(line, &field.name, "the column is there twice"));
        }
    }
    for field in fields {
        if field.required && !names.contains(&field.name) {
            wrong.push(problem(line, &field.name, "the column is missing"));
        }
    }
    if !wrong.is_empty() {
        wrong.truncate(limits.max_errors);
        return Err(wrong);
    }
    Ok(columns)
}

/// One row, as one value per field in field order. Gives the problems of the row
/// as `(field, message)` pairs when it is bad.
fn row(cells: &[String], columns: &[usize], fields: &[Field], limits: Limits) -> Result<Vec<Val>, Vec<(String, String)>> {
    if cells.len() != columns.len() {
        let message = format!("the line has {} cells, and the file has {} columns", cells.len(), columns.len());
        return Err(vec![(String::new(), message)]);
    }
    for (cell, &column) in cells.iter().zip(columns) {
        if cell.chars().count() > limits.max_cell {
            let message = format!("a cell has at most {} characters", limits.max_cell);
            return Err(vec![(fields[column].name.clone(), message)]);
        }
    }
    let mut values = vec![Val::Null; fields.len()];
    let mut problems = Vec::new();
    for (cell, &column) in cells.iter().zip(columns) {
        let field = &fields[column];
        // An empty cell is no value: NULL for a nullable field, the default otherwise.
        if cell.is_empty() && (field.nullable || !field.required) {
            continue;
        }
        match kind::check(field.kind, cell) {
            Ok(value) => values[column] = value,
            Err(message) => problems.push((field.name.clone(), message.to_owned())),
        }
    }
    if problems.is_empty() { Ok(values) } else { Err(problems) }
}

fn whole(line: usize, message: &str) -> LineError {
    problem(line, "", message)
}

fn problem(line: usize, field: &str, message: &str) -> LineError {
    LineError { line, field: field.to_owned(), message: message.to_owned() }
}
