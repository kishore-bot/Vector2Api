//! Changes of `vector.toml` as text, so that comments and layout stay. What was
//! changed is then parsed and compared by the caller (`reshape.rs`), and here for
//! `new feature`: a file written in a way that these edits do not know is
//! refused, not guessed at.

use toml::{Table, Value};

use super::Shape;
use crate::edit::array::{insert, remove, scan};
use crate::edit::project::{self, USE};
use crate::edit::spot::{Spot, body_of, header_of, locate};
use crate::edit::text::{Line, eol_of, slice};

/// `[services.NAME]` as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Service {
    pub name: String,
    pub features: Vec<String>,
}

pub(super) fn parse(text: &str) -> Result<Table, String> {
    text.parse::<Table>()
        .map_err(|error| format!("vector.toml is not valid TOML: {}", error.message()))
}

pub(super) fn texts(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(list)) => list.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

/// The services of the base file, in the order of their names.
pub(super) fn services(table: &Table) -> Vec<Service> {
    let Some(Value::Table(all)) = table.get("services") else {
        return Vec::new();
    };
    let mut found: Vec<Service> = all
        .iter()
        .map(|(name, one)| Service {
            name: name.clone(),
            features: texts(one.get("features")),
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

pub(super) fn kind(table: &Table) -> Option<&str> {
    table.get("shape")?.get("kind")?.as_str()
}

/// Whether the module `testing` is in use in the flavor dev.
pub(super) fn testing_in_dev(text: &str) -> bool {
    let Ok(table) = parse(text) else {
        return false;
    };
    let dev = table
        .get("flavors")
        .and_then(|flavors| flavors.get("dev")?.get("modules")?.get("use"));
    let base = table.get("modules").and_then(|modules| modules.get("use"));
    texts(dev.or(base)).iter().any(|name| name == "testing")
}

/// For `new feature` in a split app: the text with the feature in one service.
/// `None`: the app is not split and nothing changes.
pub(super) fn add_to_service(
    text: Option<&str>,
    feature: &str,
    wanted: Option<&str>,
) -> Result<Option<String>, String> {
    let split = text.map(parse).transpose()?;
    let found = split.as_ref().filter(|table| kind(table) == Some(Shape::Services.word()));
    let (Some(text), Some(table)) = (text, found) else {
        return match wanted {
            Some(_) => Err("--service needs [shape] kind = \"services\". Nothing was changed".into()),
            None => Ok(None),
        };
    };
    let all = services(table);
    let names: Vec<&str> = all.iter().map(|one| one.name.as_str()).collect();
    let service = match (wanted, names.as_slice()) {
        (Some(wanted), _) if names.contains(&wanted) => wanted,
        (None, [only]) => only,
        _ => {
            return Err(format!(
                "say which service gets the feature: --service NAME (one of: {}). Nothing was \
                 changed",
                names.join(", ")
            ));
        }
    };
    if all.iter().any(|one| one.features.iter().any(|name| name == feature)) {
        return Ok(None);
    }
    let new = add_item(text, &format!("services.{service}"), "features", feature)?;
    let listed = services(&parse(&new)?)
        .iter()
        .any(|one| one.name == service && one.features.iter().any(|name| name == feature));
    if !listed {
        return Err(by_hand(&format!("add \"{feature}\" to [services.{service}] features")));
    }
    Ok(Some(new))
}

pub(super) fn by_hand(what: &str) -> String {
    format!("vector.toml is written in a way that this command does not change: {what} by hand. Nothing was changed")
}

/// Adds `value` to the list `key` of `[table]`.
pub(super) fn add_item(text: &str, table: &str, key: &str, value: &str) -> Result<String, String> {
    let spot = Spot { table, key };
    let Some(found) = locate(text, &spot)? else {
        return Err(by_hand(&format!("add \"{value}\" to {key} of [{table}]")));
    };
    Ok(insert(text, &found.array, value, eol_of(text)))
}

/// Takes `value` out of the list `key` of `[table]`.
pub(super) fn remove_item(text: &str, table: &str, key: &str, value: &str) -> Result<String, String> {
    let spot = Spot { table, key };
    let found = locate(text, &spot)?;
    let at = found.as_ref().and_then(|found| found.array.elems.iter().position(|e| e.value == value));
    let (Some(found), Some(at)) = (found, at) else {
        return Err(by_hand(&format!("take \"{value}\" out of {key} of [{table}]")));
    };
    Ok(remove(text, &found.array, at))
}

/// Puts a module into `[modules] use`, and into the list of a flavor that has
/// one of its own.
pub(super) fn use_module(text: &str, module: &str) -> Result<String, String> {
    let mut out = text.to_owned();
    if !project::items(&out, &USE)?.iter().any(|one| one == module) {
        out = project::add(Some(&out), &USE, module)?;
    }
    for table in ["flavors.dev.modules", "flavors.uat.modules", "flavors.release.modules"] {
        let spot = Spot { table, key: "use" };
        let listed = locate(&out, &spot)?
            .map(|found| found.array.elems.iter().any(|one| one.value == module));
        if listed == Some(false) {
            out = add_item(&out, table, "use", module)?;
        }
    }
    Ok(out)
}

/// The part of a line from its comment on. `#` inside a string does not count.
fn comment_of(line: &str) -> Option<&str> {
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' => return Some(&line[at..]),
            None => {}
        }
    }
    None
}

/// The lines of a key of a section: more than one when its list spans lines.
fn key_end(text: &str, line: &Line) -> Result<usize, String> {
    let code = slice(text, line);
    let Some(equal) = code.find('=') else {
        return Ok(line.next);
    };
    let value = code[equal + 1..].trim_start();
    if !value.starts_with('[') {
        return Ok(line.next);
    }
    let open = line.start + code.len() - value.len();
    let close = scan(text, open)?.close;
    Ok(text[close..].find('\n').map_or(text.len(), |found| close + found + 1))
}

/// Removes `[table]` and its keys. Comments and blank lines stay.
pub(super) fn remove_section(text: &str, table: &str) -> Result<String, String> {
    let header = header_of(text, table)
        .ok_or_else(|| by_hand(&format!("remove the section [{table}]")))?;
    let eol = eol_of(text);
    let mut kept = String::new();
    let comment = |line: &Line, kept: &mut String| {
        if let Some(found) = comment_of(slice(text, line)) {
            kept.push_str(found);
            kept.push_str(eol);
        }
    };
    comment(&header, &mut kept);
    let mut done = header.next;
    let mut end = header.next;
    for line in body_of(text, &header) {
        // A `[` at the start of a line inside a list is not the next table.
        if line.start < done {
            continue;
        }
        let code = slice(text, &line).trim_start();
        if code.is_empty() || code.starts_with('#') {
            kept.push_str(&text[line.start..line.next]);
        } else {
            let stop = key_end(text, &line)?;
            comment(&line, &mut kept);
            done = stop;
        }
        end = line.next.max(done);
    }
    let mut out = format!("{}{kept}{}", &text[..header.start], &text[end.max(done)..]);
    // A removed section leaves no two blank lines in a row behind it.
    let double = format!("{eol}{eol}{eol}");
    while out.contains(&double) && !text.contains(&double) {
        out = out.replace(&double, &format!("{eol}{eol}"));
    }
    Ok(out)
}

/// Sets `[shape] kind`.
pub(super) fn set_kind(text: &str, shape: Shape) -> String {
    let eol = eol_of(text);
    let line_of_kind = format!("kind = \"{}\"", shape.word());
    let Some(header) = header_of(text, "shape") else {
        let gap = if text.is_empty() { String::new() } else if text.ends_with('\n') { eol.into() } else { format!("{eol}{eol}") };
        return format!("{text}{gap}[shape]{eol}{line_of_kind}{eol}");
    };
    let found = body_of(text, &header).into_iter().find(|line| {
        let rest = slice(text, line).trim_start().strip_prefix("kind");
        rest.is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    match found {
        Some(line) => {
            let tail = comment_of(slice(text, &line)).map_or(String::new(), |c| format!("  {c}"));
            format!("{}{line_of_kind}{tail}{}", &text[..line.start], &text[line.end..])
        }
        None if header.next == header.end => format!("{text}{eol}{line_of_kind}{eol}"),
        None => format!("{}{line_of_kind}{eol}{}", &text[..header.next], &text[header.next..]),
    }
}

/// Appends `[services.NAME]`. The names are checked by the caller.
pub(super) fn add_section(text: &str, service: &str, features: &[String], port: u16) -> String {
    let eol = eol_of(text);
    let gap = if text.ends_with('\n') { eol.to_owned() } else { format!("{eol}{eol}") };
    let list: Vec<String> = features.iter().map(|name| format!("\"{name}\"")).collect();
    format!(
        "{text}{gap}[services.{service}]{eol}features = [{}]{eol}url = \"https://127.0.0.1:{port}\"{eol}",
        list.join(", ")
    )
}
