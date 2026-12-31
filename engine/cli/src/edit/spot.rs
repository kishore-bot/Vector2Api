//! Finds a key inside a table of a TOML file. A table is the lines from its
//! `[name]` line up to the next `[` line.

use super::array::{Array, scan};
use super::text::{Line, lines, slice};

/// Where a key lives: its table and its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot<'a> {
    pub table: &'a str,
    pub key: &'a str,
}

/// Where the key was found: the table line, the key line and the array.
#[derive(Debug, Clone)]
pub struct Found {
    pub header: Line,
    pub key_line: Line,
    pub array: Array,
}

/// The table line, if the table exists. Its comment, if any, is ignored.
pub fn header_of(text: &str, table: &str) -> Option<Line> {
    lines(text).into_iter().find(|line| {
        let code = slice(text, line).split('#').next().unwrap_or("").trim();
        // `[ flavors . dev ]` is the same table.
        let inside = code.strip_prefix('[').and_then(|rest| rest.strip_suffix(']'));
        inside.is_some_and(|names| names.split('.').map(str::trim).eq(table.split('.')))
    })
}

/// The lines of the table body after its header, up to the next table.
pub fn body_of(text: &str, header: &Line) -> Vec<Line> {
    lines(text)
        .into_iter()
        .filter(|line| line.start >= header.next)
        .take_while(|line| !slice(text, line).trim_start().starts_with('['))
        .collect()
}

/// Finds the key and its array. `Ok(None)` when the table or the key is missing.
pub fn locate(text: &str, spot: &Spot<'_>) -> Result<Option<Found>, String> {
    let Some(header) = header_of(text, spot.table) else {
        return Ok(None);
    };
    for line in body_of(text, &header) {
        let code = slice(text, &line).trim_start();
        let Some(rest) = code.strip_prefix(spot.key) else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with('=') {
            continue;
        }
        let equal = line.start + slice(text, &line).find('=').unwrap_or(0);
        let open = equal + 1 + text[equal + 1..].len() - text[equal + 1..].trim_start().len();
        if !text[open..].starts_with('[') {
            return Err(format!(
                "{} in [{}] must be a list, like [\"name\"]. Fix the file by hand",
                spot.key, spot.table
            ));
        }
        let array = scan(text, open)
            .map_err(|error| format!("{} in [{}]: {error}", spot.key, spot.table))?;
        return Ok(Some(Found {
            header,
            key_line: line,
            array,
        }));
    }
    Ok(None)
}
