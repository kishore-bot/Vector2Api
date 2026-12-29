//! Finds in the open text the things an answer names, so that unsaved edits do
//! not leave a lens on a wrong line.

use v2_studio_format::{Place, Route};

/// The last part of an id: `orders.Orders.pay` gives `pay`.
pub fn short(id: &str) -> &str {
    id.rsplit('.').next().unwrap_or(id)
}

pub fn route_id(route: &Route) -> String {
    format!("{} {}", route.method, route.path)
}

/// The name a `def` or `class` line declares.
pub fn declared(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("async ").unwrap_or(line);
    let rest = line
        .strip_prefix("def ")
        .or_else(|| line.strip_prefix("class "))?;
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    Some(&rest[..end]).filter(|name| !name.is_empty())
}

/// The line (from 0) that declares `name`, nearest to where `vector2` saw it.
pub fn line_of(text: &str, name: &str, at: &Place) -> Option<u32> {
    let wanted = at.line.saturating_sub(1);
    let found = text
        .lines()
        .enumerate()
        .filter(|(_, line)| declared(line) == Some(name));
    let lines = found.filter_map(|(index, _)| u32::try_from(index).ok());
    lines.min_by_key(|line| line.abs_diff(wanted))
}

/// A label of the tree: one line, not endless.
pub fn short_line(text: &str) -> String {
    let mut line = crate::run::clean::line(text);
    if line.len() > 120 {
        let end = (0..=120)
            .rev()
            .find(|at| line.is_char_boundary(*at))
            .unwrap_or(0);
        line.truncate(end);
    }
    line
}
