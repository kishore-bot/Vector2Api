//! The service `csv.write/1`. Args: `[LIST rows, LIST fields, BOOL bom]`. Answers the
//! CSV text as bytes, with `\r\n` line ends and minimal quotes, as Python's writer.

use v2_sdk::{Args, Error, Reply};

use crate::float::py_float;
use crate::kind::Kind;
use crate::spec::{self, Field};

/// A spreadsheet runs a text that starts with one of these as a formula.
const FORMULA: &[char] = &['=', '+', '-', '@', '\t', '\r', '\n'];

pub(crate) fn write(_state: &(), args: Args<'_>) -> Result<Reply, Error> {
    let rows = args.list(0)?;
    let fields = spec::fields(args.list(1)?)?;
    let mut out = Vec::new();
    if args.bool(2)? {
        out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    let header: Vec<String> = fields.iter().map(|field| safe(&field.name)).collect();
    line(&mut out, &header);
    for index in 0..rows.len() {
        let row = rows.list(index)?;
        if row.len() != fields.len() {
            let message = format!("row {index} has {} cells, and there are {} fields", row.len(), fields.len());
            return Err(Error::refused("bad_rows", message));
        }
        let mut cells = Vec::with_capacity(fields.len());
        for (column, field) in fields.iter().enumerate() {
            let text = cell(&row, column, field).map_err(|error| {
                let message = format!("row {index}, column {}: {}", field.name, error.message());
                Error::refused("bad_rows", message)
            })?;
            cells.push(text);
        }
        line(&mut out, &cells);
    }
    Ok(Reply::Bytes(out))
}

/// One cell as text. Numbers and dates are written as they are; text may be a formula.
fn cell(row: &Args<'_>, column: usize, field: &Field) -> Result<String, Error> {
    if row.is_null(column) {
        return Ok(String::new());
    }
    Ok(match field.kind {
        Kind::Int => row.int(column)?.to_string(),
        Kind::Float => py_float(row.float(column)?),
        Kind::Bool => (if row.bool(column)? { "true" } else { "false" }).to_owned(),
        kind if kind.is_free_text() => safe(row.text(column)?),
        _ => row.text(column)?.to_owned(),
    })
}

/// A text that starts like a formula gets a quote in front, so it stays text.
fn safe(text: &str) -> String {
    if text.starts_with(FORMULA) { format!("'{text}") } else { text.to_owned() }
}

fn line(out: &mut Vec<u8>, cells: &[String]) {
    // One empty cell alone would read as a blank line, so it is written as "".
    if cells.len() == 1 && cells[0].is_empty() {
        out.extend_from_slice(b"\"\"\r\n");
        return;
    }
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        // `;` and a tab too: many spreadsheets split there, and what follows could be a formula.
        if cell.contains([',', ';', '\t', '"', '\r', '\n']) {
            out.push(b'"');
            out.extend_from_slice(cell.replace('"', "\"\"").as_bytes());
            out.push(b'"');
        } else {
            out.extend_from_slice(cell.as_bytes());
        }
    }
    out.extend_from_slice(b"\r\n");
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn a_cell_with_another_separator_stays_one_cell() {
        let mut out = Vec::new();
        line(&mut out, &["a;=1+1".into(), "b\t=1".into(), "c".into()]);
        assert_eq!(out, b"\"a;=1+1\",\"b\t=1\",c\r\n");
    }
}
