//! Decisions and lessons share one Markdown format between the CLI and MCP.

mod files;
mod sources;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use v2_devtools_core::{credentials, escape};

use self::files::{FOLDER, parse_id};
use self::sources::Sources;
use crate::search;

#[derive(Deserialize, Serialize)]
struct Head {
    title: String,
    date: toml::Value,
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaces: Option<String>,
    #[serde(default)]
    seen: BTreeMap<String, String>,
}

fn default_kind() -> String {
    "decision".to_owned()
}

pub(crate) struct Draft<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub kind: &'a str,
    pub about: &'a [String],
    pub replaces: Option<&'a str>,
}

struct Decision {
    number: u32,
    head: Head,
    why: String,
}

fn valid_name(name: &str) -> bool {
    name.len() < 400 && name.split('.').all(|part| {
        let mut bytes = part.bytes();
        bytes.next().is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
            && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
    })
}

fn validate(title: &str, why: &str, kind: &str, replaces: Option<&str>) -> Result<(), String> {
    if slug(title).is_empty() || title.chars().count() > 120 || title.chars().any(char::is_control) {
        return Err("give a title of one line, up to 120 characters".into());
    }
    if why.trim().is_empty() || why.len() > 4_000 || why.contains('\0') {
        return Err("say why, in up to 4000 bytes".into());
    }
    if !matches!(kind, "decision" | "lesson") {
        return Err("use decision or lesson for the kind".into());
    }
    if replaces.is_some_and(|id| parse_id(id).is_none()) {
        return Err("give the old decision number, such as 0002".into());
    }
    let all = format!("{title}\n{why}");
    if credentials::redact(&all) != all {
        return Err("remove what looks like a secret".into());
    }
    Ok(())
}

fn parse(number: u32, text: &str) -> Option<Decision> {
    let rest = text.strip_prefix("+++\n")?;
    let (head, why) = rest.split_once("\n+++\n")?;
    let head: Head = toml::from_str(head).ok()?;
    let why = why.trim();
    validate(&head.title, why, &head.kind, head.replaces.as_deref()).ok()?;
    if head.seen.len() > 20
        || head.replaces.as_deref().and_then(parse_id).is_some_and(|replaced| replaced >= number)
        || !head.seen.iter().all(|(name, digest)| valid_name(name) && digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return None;
    }
    let day = match &head.date {
        toml::Value::Datetime(day) if day.date.is_some() && day.time.is_none() => day.to_string(),
        toml::Value::String(day) => day.clone(),
        _ => return None,
    };
    let day: toml::value::Datetime = day.parse().ok()?;
    if day.date.is_none() || day.time.is_some() {
        return None;
    }
    Some(Decision { number, head, why: why.to_owned() })
}

fn rendered(head: &Head, why: &str) -> Result<String, String> {
    let head = toml::to_string(head).map_err(|_| "the decision information cannot be written")?;
    Ok(format!("+++\n{head}+++\n\n{}\n", why.trim()))
}

pub(crate) struct Listing {
    pub text: String,
    pub stale_or_broken: bool,
}

pub(crate) fn list(root: &Path, words: &str, include_replaced: bool) -> Result<Listing, String> {
    let fail = |error: std::io::Error| error.to_string();
    let Some(folder) = files::folder(root, false).map_err(fail)? else {
        return Ok(empty());
    };
    let entries = files::files(&folder).map_err(fail)?;
    let mut decisions = Vec::new();
    let mut broken = Vec::new();
    let mut numbers = BTreeSet::new();
    for (number, path) in entries {
        if !numbers.insert(number) {
            broken.push(format!("{number:04} has more than one file"));
            continue;
        }
        match files::read(&path).ok().and_then(|text| parse(number, &text)) {
            Some(decision) => decisions.push(decision),
            None => broken.push(format!("{number:04} is not a valid decision file")),
        }
    }
    let replaced: BTreeSet<_> = decisions.iter().filter_map(|one| one.head.replaces.as_deref().and_then(parse_id)).collect();
    let source = if decisions.iter().any(|one| !one.head.seen.is_empty()) {
        Some(Sources::read(root).map_err(fail)?)
    } else {
        None
    };
    let mut stale_or_broken = !broken.is_empty();
    let asked = search::words(words);
    let mut output = Vec::new();
    for decision in decisions {
        let old = replaced.contains(&decision.number);
        if old && !include_replaced {
            continue;
        }
        let stale: Vec<_> = decision.head.seen.iter().filter_map(|(name, stored)| {
            let current = source.as_ref().and_then(|source| source.find(name).ok());
            (current != Some(stored.as_str())).then_some(name.as_str())
        }).collect();
        stale_or_broken |= !old && !stale.is_empty();
        let found = search::words(&format!("{} {}", decision.head.title, decision.why));
        if !asked.is_empty() && !asked.iter().any(|word| found.contains(word)) {
            continue;
        }
        let state = if old { " replaced" } else { "" };
        let stale = if stale.is_empty() { String::new() } else { format!(" stale ({})", stale.join(", ")) };
        let why: String = decision.why.chars().take(400).collect();
        let display = credentials::redact(&format!("{}: {why}", decision.head.title));
        output.push(format!("{:04}{state}{stale} {}", decision.number, escape(&display)));
    }
    output.extend(broken);
    if output.is_empty() {
        return Ok(empty());
    }
    Ok(Listing { text: output.join("\n"), stale_or_broken })
}

fn empty() -> Listing {
    Listing { text: "no decision is written down".to_owned(), stale_or_broken: false }
}

/// Add a note. References are resolved before anything in the project is written.
pub(crate) fn write(root: &Path, draft: Draft<'_>) -> Result<String, String> {
    validate(draft.title, draft.why, draft.kind, draft.replaces)?;
    if draft.about.len() > 20 || draft.about.iter().any(|name| !valid_name(name)) {
        return Err("give up to 20 class or function names".into());
    }
    let mut seen = BTreeMap::new();
    if !draft.about.is_empty() {
        let source = Sources::read(root).map_err(|error| error.to_string())?;
        for name in draft.about {
            if seen.insert(name.clone(), source.find(name)?.to_owned()).is_some() {
                return Err("give each declaration only once".into());
            }
        }
    }
    let fail = |error: std::io::Error| format!("cannot write in docs/decisions: {error}");
    let folder = files::folder(root, true).map_err(fail)?.ok_or("the decision folder is missing")?;
    let _lock = files::lock(root).map_err(fail)?;
    let entries = files::files(&folder).map_err(fail)?;
    if let Some(replaces) = draft.replaces.and_then(parse_id) {
        let mut matches = entries.iter().filter(|(number, _)| *number == replaces);
        let valid = matches.next().is_some_and(|(number, path)| {
            files::read(path).ok().and_then(|text| parse(*number, &text)).is_some()
        });
        if !valid || matches.next().is_some() {
            return Err(format!("there is no unambiguous decision {replaces:04}"));
        }
    }
    let number = entries.last().map_or(1, |(number, _)| number + 1);
    if number > 9999 || entries.len() >= files::MOST_FILES - 1 {
        return Err("the decision folder is full".into());
    }
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let (year, month, day) = date(seconds / 86_400);
    let day = format!("{year:04}-{month:02}-{day:02}").parse().map_err(|_| "the current date is not valid")?;
    let head = Head {
        title: draft.title.to_owned(),
        date: toml::Value::Datetime(day),
        kind: draft.kind.to_owned(),
        replaces: draft.replaces.map(str::to_owned),
        seen,
    };
    let name = format!("{number:04}-{}.md", slug(draft.title));
    files::save(&folder, &folder.join(&name), &rendered(&head, draft.why)?, false).map_err(fail)?;
    Ok(format!("{FOLDER}/{name}"))
}

pub(crate) fn confirm(root: &Path, id: &str) -> Result<String, String> {
    let number = parse_id(id).ok_or("give a decision number such as 0001")?;
    let fail = |error: std::io::Error| format!("cannot confirm the decision: {error}");
    let folder = files::folder(root, false).map_err(fail)?.ok_or("there are no decisions")?;
    let _lock = files::lock(root).map_err(fail)?;
    let entries = files::files(&folder).map_err(fail)?;
    let mut matches = entries.iter().filter(|(id, _)| *id == number);
    let (_, path) = matches.next().ok_or_else(|| format!("there is no decision {number:04}"))?;
    if matches.next().is_some() {
        return Err(format!("{number:04} has more than one decision file"));
    }
    let text = files::read(path).map_err(fail)?;
    let mut decision = parse(number, &text).ok_or("the decision file is not valid")?;
    if !decision.head.seen.is_empty() {
        let sources = Sources::read(root).map_err(fail)?;
        for (name, digest) in &mut decision.head.seen {
            *digest = sources.find(name)?.to_owned();
        }
    }
    files::save(&folder, path, &confirmed(&text, &decision)?, true).map_err(fail)?;
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("the decision needs a file name")?;
    Ok(format!("{FOLDER}/{name}"))
}

/// The text of a decision that is confirmed: `text` with the new digests, so
/// that what a person wrote in the head stays.
fn confirmed(text: &str, decision: &Decision) -> Result<String, String> {
    let before = parse(decision.number, text).ok_or("the decision file is not valid")?.head.seen;
    let end = text.find("\n+++\n").ok_or("the decision file is not valid")?;
    let (head, rest) = text.split_at(end);
    let lines: Vec<String> = head
        .split('\n')
        .map(|line| {
            let Some((key, value)) = line.split_once('=') else { return line.to_owned() };
            let name = key.trim().trim_matches(['"', '\'']);
            match (before.get(name), decision.head.seen.get(name)) {
                (Some(old), Some(new)) => format!("{key}={}", value.replacen(old.as_str(), new, 1)),
                _ => line.to_owned(),
            }
        })
        .collect();
    let kept = lines.join("\n") + rest;
    // Written in a way that is not one line for each: written anew.
    match parse(decision.number, &kept) {
        Some(read) if read.head.seen == decision.head.seen => Ok(kept),
        _ => rendered(&decision.head, &decision.why),
    }
}

/// Year, month and day of a count of days since 1970.
pub(crate) fn date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let number = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (era * 400 + year + u64::from(month <= 2), month, number)
}

fn slug(title: &str) -> String {
    let title = title.to_ascii_lowercase();
    let mut slug = title.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join("-");
    slug.truncate(slug.len().min(60));
    slug.trim_end_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::{confirmed, parse};

    #[test]
    fn a_confirmation_keeps_what_a_person_wrote_in_the_head() {
        let (old, new) = ("a".repeat(64), "b".repeat(64));
        let text = format!(
            "+++\n# agreed with the team\ntitle = \"One\"\ndate = 2027-01-01 # the meeting\n\n[seen]\n\
             \"shop.total\" = \"{old}\" # the rule\nplain = \"{old}\"\n+++\n\nBecause.\n"
        );
        let mut decision = parse(1, &text).expect("valid");
        for digest in decision.head.seen.values_mut() {
            digest.clone_from(&new);
        }
        assert_eq!(confirmed(&text, &decision).expect("written"), text.replace(&old, &new));
    }
}
