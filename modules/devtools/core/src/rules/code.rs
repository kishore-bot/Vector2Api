//! Protections in Python that a change takes away, and calls that open holes.

use super::{
    ALLOW_CHANGED, ALLOW_REMOVED, GUARD_REMOVED, LOG_SECRET, PUBLIC, Python, RAISED, SQL_PARTS,
    SQL_TEXT, TENANT, TENANT_UNUSED, TLS, added,
};
use super::guards::names;
use crate::credentials::secret_name;
use crate::finding::Finding;
use crate::moved::keeps;
use crate::python::{Call, Decl, Mark};

/// Keywords of a route or unit that bound what it may take.
const LIMITS: [&str; 3] = ["rate", "adaptive", "max_inflight"];

const ROUTES: [&str; 4] = ["query", "command", "stream", "session"];

fn is_route(mark: &Mark) -> bool {
    ROUTES.iter().any(|word| mark.is(word))
}

fn route(decl: &Decl) -> Option<&Mark> {
    decl.marks.iter().find(|mark| is_route(mark))
}

/// Every mark of Vector2API on a declaration, whatever its name is.
fn own(decl: &Decl) -> impl Iterator<Item = &Mark> {
    decl.marks.iter().filter(|mark| mark.name.starts_with("vector2."))
}

fn allow(mark: &Mark) -> Option<&str> {
    mark.keyword("allow").filter(|value| *value != "None")
}

fn public(mark: &Mark) -> Option<&str> {
    mark.keyword("public").filter(|value| *value != "False")
}

/// The permissions of the old declaration that the new one no longer asks
/// for, and whether it is open to anyone now.
fn permissions(before: Option<&Decl>, decl: &Decl) -> Vec<(crate::finding::Rule, String)> {
    let name = &decl.name;
    let mut out = Vec::new();
    for mark in own(decl) {
        let was = before.is_some_and(|b| own(b).any(|was| public(was) == public(mark)));
        if public(mark).is_some() && !was {
            out.push((PUBLIC, format!("{name} is now open to anyone")));
        }
    }
    // Without any mark it is no longer called from outside.
    if own(decl).next().is_none() {
        return out;
    }
    for was in before.into_iter().flat_map(own) {
        let Some(had) = allow(was) else { continue };
        // The same mark, else whatever took its place.
        let now = match own(decl).find(|mark| mark.name == was.name) {
            Some(same) => allow(same),
            None => own(decl).filter_map(allow).find(|new| *new == had).or_else(|| own(decl).find_map(allow)),
        };
        match now {
            None => out.push((ALLOW_REMOVED, format!("{name} lost allow={had}"))),
            Some(new) if new != had => {
                out.push((ALLOW_CHANGED, format!("{name} changed allow={had} to {new}")));
            }
            Some(_) => {}
        }
    }
    out
}

fn unit(decl: &Decl) -> Option<&Mark> {
    decl.marks.iter().find(|mark| mark.is("unit"))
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
    for decl in &file.after.decls {
        let name = &decl.name;
        // What it was here, and what it may have been in the file it left.
        let own = file.before.decls.iter().find(|one| one.name == *name);
        let moved = file.moved.iter().filter(|one| one.name == *name);
        let olds: Vec<&Decl> = own.into_iter().chain(moved).collect();
        let mut push = |rule: crate::finding::Rule, text: String| {
            let said = |one: &Finding| one.rule.id == rule.id && one.line == decl.line && one.text == text;
            if !out.iter().any(|one| one.file == *path && said(one)) {
                out.push(Finding::new(rule, path, decl.line, text));
            }
        };
        if olds.is_empty() {
            for (rule, text) in permissions(None, decl) {
                push(rule, text);
            }
        }
        for before in olds {
            compare(before, decl, &mut push);
        }
    }
    moved_without_allow(file, out);
    super::guards::renamed(file, out);
}

/// What `decl` no longer has of what `before` had.
fn compare(before: &Decl, decl: &Decl, push: &mut impl FnMut(crate::finding::Rule, String)) {
    let name = &decl.name;
    for (rule, text) in permissions(Some(before), decl) {
        push(rule, text);
    }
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
    // Its own mention as a parameter is no use of it.
    let uses = |one: &Decl| {
        let taken = one.fields.iter().filter(|f| *f == "tenant" || *f == "tenant_id").count();
        one.tenant.saturating_sub(u32::try_from(taken).unwrap_or(u32::MAX))
    };
    if lost {
        push(TENANT, format!("{name} no longer uses the tenant"));
    } else if !decl.class && field(decl) && uses(before) > 0 && uses(decl) == 0 {
        push(TENANT_UNUSED, format!("{name} takes the tenant and no longer uses it"));
    }
}

fn pairs<'a>(before: &'a Decl, after: &'a Decl) -> Vec<(&'a Mark, &'a Mark)> {
    [route(before).zip(route(after)), unit(before).zip(unit(after))].into_iter().flatten().collect()
}

/// A renamed or moved route, job or step that lost its permission on the way.
fn moved_without_allow(file: &Python, out: &mut Vec<Finding>) {
    let gone = |decl: &&Decl, other: &[Decl]| !other.iter().any(|one| one.name == decl.name);
    // Only one that came over unchanged: a namesake must not hide a rename.
    let came = |decl: &&Decl| !file.moved.iter().any(|one| one.name == decl.name && keeps(decl, one));
    let lost: Vec<&Decl> = file
        .before
        .decls
        .iter()
        .filter(|decl| gone(decl, &file.after.decls))
        .filter(|decl| own(decl).any(|mark| allow(mark).is_some()))
        .collect();
    for decl in file.after.decls.iter().filter(|decl| gone(decl, &file.before.decls) && came(decl)) {
        if own(decl).any(|mark| allow(mark).is_some() || public(mark).is_some()) {
            continue;
        }
        // A route takes the place of a route, another mark of the same mark.
        let like = |was: &&&Decl| {
            own(was).filter(|mark| allow(mark).is_some()).any(|mark| {
                own(decl).any(|new| new.name == mark.name || (is_route(new) && is_route(mark)))
            })
        };
        if let Some(first) = lost.iter().find(like) {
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
