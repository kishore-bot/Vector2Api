//! Writes the answer of a run: finished JSON, straight from the rows, or cells for
//! Python. Written once, before the commit, so a reply error never follows a
//! committed write.

use std::sync::Arc;

use crate::cursor;
use crate::datum::Datum;
use crate::driver::{Fault, Rows};
use crate::failure::Failure;
use crate::fill::Ctx;
use crate::json;
use crate::program::{Col, Hidden, Reply};

/// The answer of a run.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// Finished JSON bytes.
    Json(Vec<u8>),
    /// A value, for the Python side, which reads it as a cell.
    Cells(Datum),
}

/// What a run leaves behind: its slots and the rows of each statement.
pub struct Done<R> {
    pub slots: Vec<Datum>,
    pub results: Vec<Option<R>>,
}

use crate::fill::as_span;

/// Starts the JSON buffer with room for a typical answer.
const FIRST_BYTES: usize = 256;

pub fn write<R: Rows>(reply: &Reply, done: &Done<R>, ctx: &Ctx<'_>, json: bool) -> Result<Out, Failure> {
    if json {
        let mut out = Vec::with_capacity(FIRST_BYTES);
        write_json(reply, done, ctx, &mut out)?;
        Ok(Out::Json(out))
    } else {
        Ok(Out::Cells(cells(reply, done, ctx)?))
    }
}

fn not_a_text(name: &str) -> Failure {
    fault(Fault::Broken(format!("the JSON column \"{name}\" did not come back as a text")))
}

fn fault(error: Fault) -> Failure {
    Failure::Fault(error)
}

fn rows<R: Rows>(done: &Done<R>, op: usize) -> Result<&R, Failure> {
    done.results
        .get(op)
        .and_then(Option::as_ref)
        .ok_or_else(|| fault(Fault::Broken("a reply reads a statement that gave nothing".into())))
}

fn slot_value<R>(done: &Done<R>, slot: crate::op::Slot) -> Result<&Datum, Failure> {
    done.slots
        .get(usize::from(slot.0))
        .ok_or_else(|| fault(Fault::Broken("a reply reads a slot that is not filled".into())))
}

/// How many rows a page asks for. The check of the page size made it a number.
fn page_size<R>(done: &Done<R>, slot: crate::op::Slot) -> Result<usize, Failure> {
    match slot_value(done, slot)? {
        Datum::Int(number) => usize::try_from(*number)
            .map_err(|_| fault(Fault::Form("the page size must be 1 or more".into()))),
        _ => Err(fault(Fault::Form("the page size must be a whole number".into()))),
    }
}

fn comma(out: &mut Vec<u8>, index: usize) {
    if index > 0 {
        out.push(b',');
    }
}

fn write_json<R: Rows>(reply: &Reply, done: &Done<R>, ctx: &Ctx<'_>, out: &mut Vec<u8>) -> Result<(), Failure> {
    match reply {
        Reply::Nothing => out.extend_from_slice(b"null"),
        Reply::Slot(slot) => json::datum(slot_value(done, *slot)?, out).map_err(fault)?,
        Reply::Document { slot, shape, field } => match slot_value(done, *slot)? {
            Datum::Null => out.extend_from_slice(b"null"),
            value => shape.write(value, field, out).map_err(fault)?,
        },
        Reply::Row { op, cols } => {
            let found = rows(done, *op)?;
            if found.is_empty() {
                out.extend_from_slice(b"null");
            } else {
                json_object(found, 0, cols, ctx, out)?;
            }
        }
        Reply::Rows { op, cols } | Reply::Groups { op, cols } => {
            let found = rows(done, *op)?;
            out.push(b'[');
            for row in 0..found.len() {
                comma(out, row);
                json_object(found, row, cols, ctx, out)?;
            }
            out.push(b']');
        }
        Reply::Page { op, cols, size, cursor, sealed, names } => {
            let found = rows(done, *op)?;
            let shown = page_size(done, *size)?.min(found.len());
            match names {
                None => out.extend_from_slice(b"{\"items\":["),
                Some(names) => {
                    out.push(b'{');
                    out.extend_from_slice(&names[0].json);
                    out.push(b'[');
                }
            }
            for row in 0..shown {
                comma(out, row);
                json_object(found, row, cols, ctx, out)?;
            }
            match names {
                None => out.extend_from_slice(b"],\"next\":"),
                Some(names) => {
                    out.extend_from_slice(b"],");
                    out.extend_from_slice(&names[1].json);
                }
            }
            if found.len() > shown && shown > 0 {
                // The cursor is an opaque text: the JSON list of the order values, in base64url.
                let mut values = Vec::with_capacity(FIRST_BYTES);
                values.push(b'[');
                for (index, column) in cursor.iter().enumerate() {
                    comma(&mut values, index);
                    found
                        .write_json(shown - 1, usize::from(*column), &mut values)
                        .map_err(fault)?;
                }
                values.push(b']');
                out.push(b'"');
                cursor_into(sealed.as_deref(), ctx, &values, out)?;
                out.push(b'"');
            } else {
                out.extend_from_slice(b"null");
            }
            out.push(b'}');
        }
        Reply::Column { op, col, one } => {
            let found = rows(done, *op)?;
            if *one {
                if found.is_empty() {
                    out.extend_from_slice(b"null");
                } else {
                    json_column(found, 0, col, ctx, out)?;
                }
            } else {
                out.push(b'[');
                for row in 0..found.len() {
                    comma(out, row);
                    json_column(found, row, col, ctx, out)?;
                }
                out.push(b']');
            }
        }
        Reply::Object(items) => {
            out.push(b'{');
            for (index, (name, inner)) in items.iter().enumerate() {
                comma(out, index);
                out.extend_from_slice(&name.json);
                write_json(inner, done, ctx, out)?;
            }
            out.push(b'}');
        }
        Reply::List(items) => {
            out.push(b'[');
            for (index, inner) in items.iter().enumerate() {
                comma(out, index);
                write_json(inner, done, ctx, out)?;
            }
            out.push(b']');
        }
    }
    Ok(())
}

/// The text of a cursor, from the JSON list of its values. A page that hides one
/// of them seals the list, and is never written without a key. Where only a route
/// may leave it out, it is sealed when there is a key.
fn cursor_into(sealed: Option<&Hidden>, ctx: &Ctx<'_>, values: &[u8], out: &mut Vec<u8>) -> Result<(), Failure> {
    match sealed.filter(|hidden| hidden.route.is_none() || ctx.keys.is_some()) {
        None => cursor::encode_into(values, out),
        Some(hidden) => {
            let keys = ctx.keys.ok_or_else(|| fault(Fault::Broken("a sealed cursor needs encryption_key".into())))?;
            cursor::encode_into(&keys.seal_cursor(hidden, ctx.tenant, values).map_err(fault)?, out);
        }
    }
    Ok(())
}

/// The value of one column of one row.
fn json_column<R: Rows>(found: &R, row: usize, col: &Col, ctx: &Ctx<'_>, out: &mut Vec<u8>) -> Result<(), Failure> {
    if col.plain {
        return found.write_json(row, usize::from(col.column), out).map_err(fault);
    }
    match &col.shape {
        _ if col.sealed.is_some() => json::datum(&opened(found, row, col, ctx)?, out).map_err(fault)?,
        _ if col.span => {
            let value = found.get(row, usize::from(col.column)).map_err(fault)?;
            json::datum(&as_span(value), out).map_err(fault)?;
        }
        Some(shape) if !found.keeps_documents() => {
            match found.get(row, usize::from(col.column)).map_err(fault)? {
                Datum::Null => out.extend_from_slice(b"null"),
                Datum::Text(text) => shape.rewrite(&text, &col.name.text, out).map_err(fault)?,
                _ => return Err(not_a_text(&col.name.text)),
            }
        }
        _ => found
            .write_json(row, usize::from(col.column), out)
            .map_err(fault)?,
    }
    Ok(())
}

/// One row as an object: each column under its name.
fn json_object<R: Rows>(found: &R, row: usize, cols: &[Col], ctx: &Ctx<'_>, out: &mut Vec<u8>) -> Result<(), Failure> {
    out.push(b'{');
    for (index, col) in cols.iter().enumerate() {
        comma(out, index);
        out.extend_from_slice(&col.name.json);
        json_column(found, row, col, ctx, out)?;
    }
    out.push(b'}');
    Ok(())
}

fn cells<R: Rows>(reply: &Reply, done: &Done<R>, ctx: &Ctx<'_>) -> Result<Datum, Failure> {
    Ok(match reply {
        Reply::Nothing => Datum::Null,
        Reply::Slot(slot) | Reply::Document { slot, .. } => slot_value(done, *slot)?.clone(),
        Reply::Row { op, cols } => {
            let found = rows(done, *op)?;
            if found.is_empty() {
                Datum::Null
            } else {
                row_cells(found, 0, cols, ctx)?
            }
        }
        Reply::Rows { op, cols } | Reply::Groups { op, cols } => {
            let found = rows(done, *op)?;
            let mut out = Vec::with_capacity(found.len());
            for row in 0..found.len() {
                out.push(row_cells(found, row, cols, ctx)?);
            }
            Datum::List(out.into())
        }
        Reply::Page { op, cols, size, cursor, sealed, .. } => {
            let found = rows(done, *op)?;
            let shown = page_size(done, *size)?.min(found.len());
            let mut items = Vec::with_capacity(shown);
            for row in 0..shown {
                items.push(row_cells(found, row, cols, ctx)?);
            }
            let next = if found.len() > shown && shown > 0 {
                let mut values = Vec::with_capacity(cursor.len());
                for column in cursor.iter() {
                    values.push(found.get(shown - 1, usize::from(*column)).map_err(fault)?);
                }
                let mut json_bytes = Vec::with_capacity(FIRST_BYTES);
                json::datum(&Datum::List(values.into()), &mut json_bytes).map_err(fault)?;
                let mut text = Vec::with_capacity(json_bytes.len() * 4 / 3 + 4);
                cursor_into(sealed.as_deref(), ctx, &json_bytes, &mut text)?;
                Datum::Text(Arc::from(String::from_utf8_lossy(&text).as_ref()))
            } else {
                Datum::Null
            };
            Datum::List(vec![Datum::List(items.into()), next].into())
        }
        Reply::Column { op, col, one } => {
            let found = rows(done, *op)?;
            let mut out = Vec::with_capacity(found.len());
            for row in 0..found.len() {
                let value = match row_cells(found, row, std::slice::from_ref(&**col), ctx)? {
                    Datum::List(values) => values.first().cloned().unwrap_or(Datum::Null),
                    other => other,
                };
                out.push(value);
            }
            if *one {
                out.into_iter().next().unwrap_or(Datum::Null)
            } else {
                Datum::List(out.into())
            }
        }
        Reply::Object(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (_, inner) in items.iter() {
                out.push(cells(inner, done, ctx)?);
            }
            Datum::List(out.into())
        }
        Reply::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for inner in items.iter() {
                out.push(cells(inner, done, ctx)?);
            }
            Datum::List(out.into())
        }
    })
}

/// One row as a list of its values, in the order of the columns.
fn row_cells<R: Rows>(found: &R, row: usize, cols: &[Col], ctx: &Ctx<'_>) -> Result<Datum, Failure> {
    let mut values = Vec::with_capacity(cols.len());
    for col in cols {
        if col.plain {
            values.push(found.get(row, usize::from(col.column)).map_err(fault)?);
            continue;
        }
        if col.sealed.is_some() {
            values.push(opened(found, row, col, ctx)?);
            continue;
        }
        let value = found.get(row, usize::from(col.column)).map_err(fault)?;
        let value = if col.span { as_span(value) } else { value };
        values.push(match (&col.shape, value) {
            (Some(shape), Datum::Text(text)) => shape.cells(&text, &col.name.text).map_err(fault)?,
            (Some(_), Datum::Null) | (None, Datum::Null) => Datum::Null,
            (Some(_), _) => return Err(not_a_text(&col.name.text)),
            (None, value) => value,
        });
    }
    Ok(Datum::List(values.into()))
}

/// The text of an encrypted column of one row.
fn opened<R: Rows>(found: &R, row: usize, col: &Col, ctx: &Ctx<'_>) -> Result<Datum, Failure> {
    let value = found.get(row, usize::from(col.column)).map_err(fault)?;
    let Some((column, key)) = &col.sealed else { return Ok(value) };
    let key = found.get(row, usize::from(*key)).map_err(fault)?;
    let keys = ctx.keys.ok_or_else(|| fault(Fault::Broken("an encrypted field needs encryption_key".into())))?;
    keys.open(column, ctx.tenant, &key, &value).map_err(fault)
}
