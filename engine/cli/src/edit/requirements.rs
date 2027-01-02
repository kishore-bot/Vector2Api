//! The lines of the engine and of its modules in a `pyproject.toml`. TOML says
//! where each string stands, so every way to write a list is found; only the bytes
//! of our own strings change.

use std::ops::Range;

use toml::de::{DeTable, DeValue};

use super::array::{Array, Elem, insert, remove};
use super::text::eol_of;

pub const ENGINE: &str = "vector2api";
/// The markers of a module that has one file for each system.
pub const WINDOWS: &str = "sys_platform == 'win32' and platform_machine == 'AMD64'";
pub const LINUX: &str = "sys_platform == 'linux' and platform_machine == 'x86_64'";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pin {
    /// `==VERSION`: where the version stands in the line.
    Exact(Range<usize>),
    /// ` @ ADDRESS`, with the version in the name of its file.
    Address(Option<String>),
    /// No version, or a range: the developer chose it.
    Open,
}

/// One line for a package of ours, such as `vector2api-csv[x]==2.0.0 ; MARKER`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Need {
    /// As PyPI compares names: `vector2api-mcp-client`.
    name: String,
    value: String,
    /// The end of the name and its extras.
    head: usize,
    pin: Pin,
    marker: String,
}

/// A list of the file, with the values of its strings.
struct List {
    path: Vec<String>,
    array: Array,
    needs: Vec<Option<Need>>,
}

/// What `update` made of a file.
#[derive(Debug, PartialEq, Eq)]
pub struct Updated {
    pub text: String,
    /// Lines that still name another version, with their list.
    pub by_hand: Vec<String>,
    /// Lines without one version, which may or may not allow the new one.
    pub open: Vec<String>,
}

/// A name as PyPI compares it.
pub fn plain_name(name: &str) -> String {
    let mut plain = String::new();
    for c in name.chars() {
        match c {
            '-' | '_' | '.' if plain.ends_with('-') => {}
            '-' | '_' | '.' => plain.push('-'),
            _ => plain.push(c.to_ascii_lowercase()),
        }
    }
    plain
}

impl Need {
    /// `None`: a package that is not ours.
    fn parse(value: &str) -> Option<Self> {
        let end = value.find(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c)).unwrap_or(value.len());
        let name = plain_name(&value[..end]);
        if name != ENGINE && !name.starts_with("vector2api-") {
            return None;
        }
        let mut head = end;
        let space = |at: usize| at + value[at..].len() - value[at..].trim_start().len();
        if value[space(end)..].starts_with('[') {
            head = space(end) + value[space(end)..].find(']')? + 1;
        }
        let at = space(head);
        let (pin, marker) = if let Some(rest) = value[at..].strip_prefix('@') {
            let (address, rest) = rest.trim_start().split_once(char::is_whitespace).unwrap_or((rest.trim_start(), ""));
            (Pin::Address(version_in(address, &name)), rest.trim_start().strip_prefix(';').unwrap_or_default())
        } else {
            let (wanted, marker) = value[at..].split_once(';').unwrap_or((&value[at..], ""));
            let pin = match wanted.strip_prefix("==") {
                Some(version) if !version.trim().is_empty() && version.trim().chars().all(|c| c.is_ascii_alphanumeric() || ".+!".contains(c)) => {
                    let from = space(at + 2);
                    Pin::Exact(from..from + version.trim().len())
                }
                _ => Pin::Open,
            };
            (pin, marker)
        };
        Some(Self { name, value: value.to_owned(), head, pin, marker: marker.trim().to_owned() })
    }

    /// The one version that the line names.
    fn version(&self) -> Option<&str> {
        match &self.pin {
            Pin::Exact(at) => Some(&self.value[at.clone()]),
            Pin::Address(version) => version.as_deref(),
            Pin::Open => None,
        }
    }

    /// A bare name, or only `>=` of an older version.
    fn allows_newer(&self) -> bool {
        let wanted = self.value[self.head..].split(';').next().unwrap_or_default().trim();
        wanted.is_empty() || (wanted.starts_with('>') && !wanted.contains(','))
    }

    /// The marker of a system, and what the developer wrote.
    fn markers(&self) -> (&str, &str) {
        for system in [WINDOWS, LINUX] {
            if self.marker == system {
                return (system, "");
            }
            let rest = self.marker.strip_prefix('(').and_then(|rest| rest.strip_prefix(system));
            if let Some(own) = rest.and_then(|rest| rest.strip_prefix(") and (")?.strip_suffix(')')) {
                return (system, own);
            }
        }
        ("", &self.marker)
    }

    /// Lines that stand for the same wish: one for each system.
    fn same_wish(&self, other: &Self) -> bool {
        let extras = |one: &Self| one.value[..one.head].split_once('[').map(|(_, extras)| extras.to_owned());
        self.name == other.name && extras(self) == extras(other) && self.markers().1 == other.markers().1
    }

    /// This line with the version or the address of `new`.
    fn with(&self, new: &Self) -> String {
        if let (Pin::Exact(old), Some(version), Pin::Exact(_)) = (&self.pin, new.version(), &new.pin) {
            return format!("{}{version}{}", &self.value[..old.start], &self.value[old.end..]);
        }
        let marker = match (new.markers().0, self.markers().1) {
            ("", "") => String::new(),
            (one, "") | ("", one) => format!(" ; {one}"),
            (system, own) => format!(" ; ({system}) and ({own})"),
        };
        let wanted = new.value[new.head..].split(" ;").next().unwrap_or_default();
        format!("{}{wanted}{marker}", &self.value[..self.head])
    }
}

/// The version in the name of the wheel that an address ends with.
fn version_in(address: &str, name: &str) -> Option<String> {
    let file = address.split('#').next()?.rsplit('/').next()?;
    let (version, _) = file.strip_prefix(&name.replace('-', "_"))?.strip_prefix('-')?.split_once('-')?;
    Some(version.to_owned())
}

/// Every list of the file, in its order.
fn lists(text: &str) -> Result<Vec<List>, String> {
    fn walk(value: &DeValue<'_>, span: Range<usize>, path: &mut Vec<String>, found: &mut Vec<List>) {
        if let Some(table) = value.as_table() {
            for (key, value) in table.iter() {
                path.push(key.get_ref().to_string());
                walk(value.get_ref(), value.span(), path, found);
                path.pop();
            }
        } else if let Some(items) = value.as_array() {
            let elems = items.iter().map(|one| Elem {
                start: one.span().start,
                end: one.span().end,
                value: one.get_ref().as_str().unwrap_or_default().to_owned(),
            });
            let elems: Vec<Elem> = elems.collect();
            let needs = elems.iter().map(|one| Need::parse(&one.value)).collect();
            let array = Array { open: span.start, close: span.end.saturating_sub(1), elems };
            found.push(List { path: path.clone(), array, needs });
            for one in items.iter() {
                walk(one.get_ref(), one.span(), path, found);
            }
        }
    }
    let table = DeTable::parse(text).map_err(|error| format!("pyproject.toml: {}", error.message()))?;
    let mut found = Vec::new();
    for (key, value) in table.get_ref().iter() {
        walk(value.get_ref(), value.span(), &mut vec![key.get_ref().to_string()], &mut found);
    }
    found.sort_by_key(|list| list.array.open);
    Ok(found)
}

impl List {
    /// Whether the list holds what the project needs, by the standards of Python.
    fn is_of_needs(&self) -> bool {
        let path: Vec<&str> = self.path.iter().map(String::as_str).collect();
        matches!(path[..], ["project", "dependencies"] | ["project", "optional-dependencies", _] | ["dependency-groups", _])
    }
}

/// The value as TOML writes it, in the quotes it had when they can hold it.
fn literal(value: &str, old: &str) -> String {
    if old.starts_with('\'') && !value.contains('\'') {
        return format!("'{value}'");
    }
    format!("\"{}\"", escaped(value))
}

fn escaped(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The names of our packages in the lists of needs, each once.
///
/// # Errors
/// The text is not TOML.
pub fn names(text: &str) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for need in lists(text)?.into_iter().filter(List::is_of_needs).flat_map(|list| list.needs).flatten() {
        if !found.contains(&need.name) {
            found.push(need.name);
        }
    }
    Ok(found)
}

/// Writes `version` into every line of ours that names another one. `specs` gives
/// the new lines of a package, by its plain name; `None` leaves its lines alone.
///
/// # Errors
/// The text is not TOML, or would not be after the change.
pub fn update(text: &str, version: &str, specs: &dyn Fn(&str) -> Option<Vec<String>>) -> Result<Updated, String> {
    let mut text = text.to_owned();
    let old = |need: &Need| match &need.pin {
        // An address of the engine is for one Python only: nobody here knows the new one.
        Pin::Address(_) if need.name == ENGINE => false,
        _ => need.version().is_some_and(|one| one != version),
    };
    let mut done: Vec<(Vec<String>, Need)> = Vec::new();
    loop {
        let mut next = None;
        for list in lists(&text)?.into_iter().filter(List::is_of_needs) {
            let is_done = |need: &Need| done.iter().any(|(path, one)| *path == list.path && one.same_wish(need));
            let first = list.needs.iter().flatten().find(|need| old(need) && !is_done(need) && specs(&need.name).is_some());
            if let Some(first) = first.cloned() {
                next = Some((list, first));
                break;
            }
        }
        let Some((list, first)) = next else { break };
        let new: Vec<Need> = specs(&first.name).unwrap_or_default().iter().filter_map(|one| Need::parse(one)).collect();
        text = write_wish(text, &list, &first, new)?;
        done.push((list.path, first));
    }
    let (mut by_hand, mut open) = (Vec::new(), Vec::new());
    for list in lists(&text)? {
        for need in list.needs.iter().flatten() {
            let line = format!("{}: {}", list.path.join("."), need.value);
            match (&need.pin, need.version()) {
                (_, Some(one)) if one == version => {}
                (_, Some(_)) => by_hand.push(line),
                (_, None) if need.allows_newer() => {}
                _ => open.push(line),
            }
        }
    }
    Ok(Updated { text, by_hand, open })
}

/// Puts the lines `new` in the place of those in `list` that say the same as `first`.
fn write_wish(mut text: String, list: &List, first: &Need, mut new: Vec<Need>) -> Result<String, String> {
    let at: Vec<usize> = (0..list.needs.len())
        .filter(|at| list.needs[*at].as_ref().is_some_and(|need| need.pin != Pin::Open && need.same_wish(first)))
        .collect();
    // The line of a system stays the line of that system.
    let mut lines: Vec<(usize, &Need, Option<Need>)> = Vec::new();
    for index in at {
        let Some(need) = &list.needs[index] else { continue };
        let same = new.iter().position(|one| one.markers().0 == need.markers().0);
        lines.push((index, need, same.map(|at| new.remove(at))));
    }
    for (_, _, line) in &mut lines {
        if line.is_none() && !new.is_empty() {
            *line = Some(new.remove(0));
        }
    }
    let Some(last) = lines.iter().filter(|(_, _, line)| line.is_some()).map(|(index, ..)| *index).max() else {
        return Ok(text);
    };
    for (index, need, line) in lines.iter().rev() {
        if let Some(line) = line {
            let Elem { start, end, .. } = list.array.elems[*index];
            let written = literal(&need.with(line), &text[start..end]);
            text.replace_range(start..end, &written);
        }
    }
    for line in new.iter().rev() {
        text = put_after(&text, &list.path, last, &first.with(line))?;
    }
    for (index, ..) in lines.iter().rev().filter(|(_, _, line)| line.is_none()) {
        text = remove(&text, &list_at(&text, &list.path)?.array, *index);
    }
    Ok(text)
}

fn list_at(text: &str, path: &[String]) -> Result<List, String> {
    let found = lists(text)?.into_iter().find(|list| list.path == path);
    found.ok_or_else(|| format!("pyproject.toml: the list {} is gone", path.join(".")))
}

/// The text with `value` after the item `index` of a list, in the layout of that item.
fn put_after(text: &str, path: &[String], index: usize, value: &str) -> Result<String, String> {
    let mut array = list_at(text, path)?.array;
    array.elems.truncate(index + 1);
    Ok(insert(text, &array, &escaped(value), eol_of(text)))
}

/// The text without the lines of these packages, in every list of needs.
///
/// # Errors
/// The text is not TOML.
pub fn take_out(text: &str, dists: &[String]) -> Result<String, String> {
    let gone: Vec<String> = dists.iter().map(|dist| plain_name(dist)).collect();
    let mut text = text.to_owned();
    loop {
        let found = lists(&text)?.into_iter().filter(List::is_of_needs).find_map(|list| {
            let at = list.needs.iter().position(|need| need.as_ref().is_some_and(|need| gone.contains(&need.name)))?;
            Some((list, at))
        });
        let Some((list, at)) = found else { return Ok(text) };
        text = remove(&text, &list.array, at);
    }
}

/// The text with the lines `specs` beside the line of the package `beside`, in the
/// first list that has it. Without such a list nothing changes.
///
/// # Errors
/// The text is not TOML.
pub fn add_beside(text: &str, beside: &str, specs: &[String]) -> Result<String, String> {
    let beside = plain_name(beside);
    let place = lists(text)?.into_iter().filter(List::is_of_needs).find_map(|list| {
        let at = list.needs.iter().rposition(|need| need.as_ref().is_some_and(|need| need.name == beside))?;
        Some((list.path, at))
    });
    let Some((path, at)) = place else { return Ok(text.to_owned()) };
    specs.iter().rev().try_fold(text.to_owned(), |text, spec| put_after(&text, &path, at, spec))
}

#[cfg(test)]
mod tests;
