//! Statements of a script before the placeholders are known. A value is a marker
//! in the text: `\u{1}n\u{2}` for slot `n`, `\u{3}n\u{2}` for the `n`-th extra
//! argument of the statement (an item, a list of keys, a table of rows). One pass
//! at the end turns every marker into `?` and collects the arguments in the order
//! of the text, so a slot named twice is bound twice.

use v2_db::model::Kind;
use v2_db::op::Slot;

use crate::compiled::Column;
use crate::dialect::Bind;
use crate::script::{Arg, Repeat, Role, Statement};

/// Splits the text of a block statement into prefix, one row, and suffix.
pub(crate) const SPLIT: char = '\u{4}';

/// The marker of a slot: the value of the list of the same number, bound by the driver.
#[must_use]
pub fn slot_marker(slot: u16) -> String {
    format!("\u{1}{slot}\u{2}")
}

/// The marker of an extra argument at `index` of its statement.
#[must_use]
pub(crate) fn extra_marker(index: usize) -> String {
    format!("\u{3}{index}\u{2}")
}

/// Adds an extra argument to a statement and gives its marker.
pub(crate) fn extra(extras: &mut Vec<Arg>, arg: Arg) -> String {
    extras.push(arg);
    extra_marker(extras.len() - 1)
}

/// The item of a list slot at the place that runs now. The kind of the slot is
/// recorded as a list; the text holds the value cast to its kind.
pub(crate) fn item(
    cx: &mut crate::cx::Cx<'_>,
    extras: &mut Vec<Arg>,
    slot: Slot,
    kind: Kind,
) -> Result<String, String> {
    cx.register(slot, kind, true)?;
    let marker = extra(extras, Arg::Item(slot.0, kind));
    Ok(cx.d.cast(&marker, Bind { kind, list: false }))
}

/// One statement before its placeholders are known.
pub(crate) struct Raw {
    pub(crate) sql: String,
    pub(crate) extras: Vec<Arg>,
    pub(crate) role: Role,
    pub(crate) repeat: Repeat,
    pub(crate) columns: Vec<Column>,
}

impl Raw {
    pub(crate) fn once(sql: String, extras: Vec<Arg>, role: Role, columns: Vec<Column>) -> Self {
        Self {
            sql,
            extras,
            role,
            repeat: Repeat::Once,
            columns,
        }
    }
}

/// Turns the markers of a statement into `?` and its arguments. For a block the
/// row between two `SPLIT` marks is repeated `rows` times, and the arguments are
/// those of one row.
pub(crate) fn finish(raw: Raw, binds: &[Bind]) -> Result<Statement, String> {
    let Raw {
        sql,
        extras,
        role,
        repeat,
        columns,
    } = raw;
    let (text, args) = match repeat {
        Repeat::Block { rows } => {
            let parts: Vec<&str> = sql.split(SPLIT).collect();
            let [prefix, row, suffix] = parts.as_slice() else {
                return Err("internal: a block statement has no row".into());
            };
            let (one, args) = render(row, binds, &extras)?;
            let repeated = vec![one.as_str(); usize::from(rows)].join(", ");
            (format!("{prefix}{repeated}{suffix}"), args)
        }
        _ => render(&sql, binds, &extras)?,
    };
    Ok(Statement {
        sql: text,
        args,
        role,
        repeat,
        columns,
    })
}

fn render(text: &str, binds: &[Bind], extras: &[Arg]) -> Result<(String, Vec<Arg>), String> {
    let mut out = String::with_capacity(text.len());
    let mut args = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1}' && c != '\u{3}' {
            out.push(c);
            continue;
        }
        let mut digits = String::new();
        loop {
            match chars.next() {
                Some('\u{2}') => break,
                Some(d) if d.is_ascii_digit() => digits.push(d),
                _ => return Err("internal: a value marker of a statement is broken".into()),
            }
        }
        let n: usize = digits
            .parse()
            .map_err(|_| "internal: a value marker has no number".to_owned())?;
        if c == '\u{1}' {
            let slot = u16::try_from(n).map_err(|_| "internal: too many values".to_owned())?;
            let bind = binds
                .get(n)
                .copied()
                .ok_or_else(|| format!("internal: value {n} has no kind"))?;
            args.push(Arg::Slot(slot, bind));
        } else {
            let arg = extras
                .get(n)
                .cloned()
                .ok_or_else(|| format!("internal: extra value {n} is missing"))?;
            args.push(arg);
        }
        out.push('?');
    }
    Ok((out, args))
}
