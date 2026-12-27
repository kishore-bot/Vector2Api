//! Protections in Python that a change takes away, and calls that open holes.

use super::{
    ALLOW_CHANGED, ALLOW_REMOVED, GUARD_REMOVED, LOG_SECRET, PUBLIC, Python, RAISED, SQL_PARTS,
    SQL_TEXT, TENANT, TLS, added,
};
use crate::credentials::secret_name;
use crate::finding::Finding;
use crate::python::{Call, Decl, Mark};

/// Keywords of a route or unit that bound what it may take.
const LIMITS: [&str; 3] = ["rate", "adaptive", "max_inflight"];

fn route(decl: &Decl) -> Option<&Mark> {
    decl.marks.iter().find(|mark| ["query", "command", "stream"].iter().any(|word| mark.is(word)))
}

fn unit(decl: &Decl) -> Option<&Mark> {
    decl.marks.iter().find(|mark| mark.is("unit"))
}

/// The names in `(Owner, Signed)`.
fn names(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect()
}

fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_'))
        .filter_map(|word| word.replace('_', "").parse().ok())
        .collect()
}

/// Requests a second of `Rate(100, per="hour")`. The window is a minute when
/// it is not named.
fn rate(text: &str) -> Option<f64> {
    let inner = text.strip_prefix("Rate(")?.strip_suffix(')')?;
    let [requests] = numbers(inner)[..] else { return None };
    let seconds = if inner.contains("second") {
        1.0
    } else if inner.contains("hour") {
        3600.0
    } else {
        60.0
    };
    Some(requests / seconds)
}

/// Whether the new value of a limit may let more through.
fn may_raise(before: &str, after: Option<&str>) -> bool {
    let Some(after) = after else { return true };
    if before == after {
        return false;
    }
    if let (Some(old), Some(new)) = (rate(before), rate(after)) {
        return new > old;
    }
    let (old, new) = (numbers(before), numbers(after));
    old.is_empty() || old.len() != new.len() || old.iter().zip(&new).any(|(a, b)| b > a)
}

pub fn protections(file: &Python, out: &mut Vec<Finding>) {
    if file.is_test() {
        return;
    }
    let path = &file.path;
    let old = |name: &str| file.before.decls.iter().find(|decl| decl.name == name);
    for decl in &file.after.decls {
        let before = old(&decl.name);
        let name = &decl.name;
        let mut push = |rule, text: String| out.push(Finding::new(rule, path, decl.line, text));
        if let Some(mark) = route(decl) {
            let was = before.and_then(route);
            let public = mark.keyword("public").filter(|value| *value != "False");
            if public.is_some() && was.and_then(|was| was.keyword("public")) != public {
                push(PUBLIC, format!("{name} is now open to anyone"));
            }
            if let Some(had) = was.and_then(|was| was.keyword("allow")) {
                match mark.keyword("allow") {
                    None | Some("None") => push(ALLOW_REMOVED, format!("{name} lost allow={had}")),
                    Some(new) if new != had => {
                        push(ALLOW_CHANGED, format!("{name} changed allow={had} to {new}"));
                    }
                    Some(_) => {}
                }
            }
        }
        let Some(before) = before else { continue };
        for (was, mark) in pairs(before, decl) {
            for key in ["guards", "around"] {
                let kept = names(mark.keyword(key).unwrap_or(""));
                for lost in names(was.keyword(key).unwrap_or("")) {
                    if !kept.contains(&lost) {
                        push(GUARD_REMOVED, format!("{name} no longer runs {lost} of {key}="));
                    }
                }
            }
            for key in LIMITS {
                if let Some(had) = was.keyword(key)
                    && may_raise(had, mark.keyword(key))
                {
                    push(RAISED, format!("{name}: {key}={had} was raised or removed"));
                }
            }
        }
        for mark in &before.marks {
            if (mark.is("guard") || mark.is("around")) && !decl.marks.iter().any(|m| m.name == mark.name) {
                push(GUARD_REMOVED, format!("{name} is no longer a guard or around"));
            }
        }
        let field = |one: &Decl| one.fields.iter().any(|f| f == "tenant" || f == "tenant_id");
        let lost = match decl.class {
            true => field(before) && !field(decl),
            false => before.tenant > 0 && decl.tenant == 0,
        };
        if lost {
            push(TENANT, format!("{name} no longer uses the tenant"));
        }
    }
    moved_without_allow(file, out);
}

fn pairs<'a>(before: &'a Decl, after: &'a Decl) -> Vec<(&'a Mark, &'a Mark)> {
    [route(before).zip(route(after)), unit(before).zip(unit(after))].into_iter().flatten().collect()
}

/// A renamed or moved route that lost its permission on the way.
fn moved_without_allow(file: &Python, out: &mut Vec<Finding>) {
    let gone = |decl: &&Decl, other: &[Decl]| !other.iter().any(|one| one.name == decl.name);
    let lost: Vec<&Decl> = file
        .before
        .decls
        .iter()
        .filter(|decl| gone(decl, &file.after.decls))
        .filter(|decl| route(decl).is_some_and(|mark| mark.keyword("allow").is_some()))
        .collect();
    let Some(first) = lost.first() else { return };
    for decl in file.after.decls.iter().filter(|decl| gone(decl, &file.before.decls)) {
        if route(decl).is_some_and(|m| m.keyword("allow").is_none() && m.keyword("public").is_none()) {
            let text = format!("{} may be {} without its allow=", decl.name, first.name);
            out.push(Finding::new(ALLOW_REMOVED, &file.path, decl.line, text));
        }
    }
}

fn logs(call: &Call) -> bool {
    let (head, last) = call.name.rsplit_once('.').unwrap_or(("", &call.name));
    let method = ["debug", "info", "warning", "error", "exception", "critical", "log"].contains(&last);
    call.name == "print" || (method && head.to_ascii_lowercase().contains("log"))
}

pub fn calls(file: &Python, out: &mut Vec<Finding>) {
    let path = &file.path;
    for (what, line) in added(&file.before.weak, &file.after.weak, |one| one.0.clone()) {
        let text = format!("the check `{what}` is switched off");
        out.push(Finding::new(TLS, path, *line, text));
    }
    let leaks = |calls: &[Call]| -> Vec<(String, u32)> {
        let one = |call: &Call| {
            let name = call.reads.iter().find(|read| secret_name(read))?;
            logs(call).then(|| (name.clone(), call.line))
        };
        calls.iter().filter_map(one).collect()
    };
    for (name, line) in added(&leaks(&file.before.calls), &leaks(&file.after.calls), |o| o.0.clone()) {
        out.push(Finding::new(LOG_SECRET, path, *line, format!("`{name}` is written to the log")));
    }
}

pub fn sql(file: &Python, out: &mut Vec<Finding>) {
    let path = &file.path;
    if file.is_test() || path.split('/').any(|part| part == "migrations") {
        return;
    }
    let key = |one: &(u32, String)| one.1.clone();
    let mut lines = std::collections::BTreeSet::new();
    for (line, _) in added(&file.before.assembled, &file.after.assembled, key) {
        if !lines.insert(*line) {
            continue;
        }
        let text = "SQL is put together from parts, so a value can change the statement";
        out.push(Finding::new(SQL_PARTS, path, *line, text));
    }
    for (line, _) in added(&file.before.sql, &file.after.sql, key) {
        if !file.after.assembled.iter().any(|(at, _)| at == line) {
            out.push(Finding::new(SQL_TEXT, path, *line, "new SQL written as text"));
        }
    }
}
