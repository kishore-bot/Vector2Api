//! Which runs of module commands an invocation means: which entries, in which
//! order, with which words. No Python and no database here.

use v2_cli::batch::{Batch, Job};
use v2_config::EntryKind;
use v2_loader::CommandSpec;

/// A command that a module in use gives.
pub(super) struct Found {
    pub module: String,
    pub spec: CommandSpec,
}

/// Which words the engine runs on its own.
#[derive(Clone, Copy)]
pub(super) enum Own {
    /// Before a version of `vector2 dev` serves.
    Dev,
    /// Before `vector2 run` serves.
    Start,
    /// Before `vector2 run --migrate` serves.
    StartMigrate,
}

impl Own {
    fn words(self, spec: &CommandSpec) -> &[String] {
        match self {
            Self::Dev => &spec.dev,
            Self::Start => &spec.start,
            Self::StartMigrate => &spec.start_migrate,
        }
    }
}

fn label(entry: &EntryKind) -> String {
    format!("[{}]", entry.path())
}

/// The runs of the engine's own words: once for a command without an entry, and
/// once for each entry, in the order of vector.toml, with the words of the module
/// that owns it.
pub(super) fn own_jobs(found: &[Found], entries: &[EntryKind], own: Own) -> Batch {
    let mut jobs = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for one in found.iter().filter(|one| one.spec.entry.is_none() && !own.words(&one.spec).is_empty()) {
        if !seen.contains(&one.spec.name.as_str()) {
            seen.push(&one.spec.name);
            jobs.push(Job {
                label: one.spec.name.clone(),
                service: one.spec.service.clone(),
                words: own.words(&one.spec).to_vec(),
                ..Job::default()
            });
        }
    }
    for entry in entries {
        for one in found.iter().filter(|one| one.module == entry.kind && one.spec.entry.is_some()) {
            if own.words(&one.spec).is_empty() {
                continue;
            }
            jobs.push(Job {
                label: label(entry),
                service: one.spec.service.clone(),
                entry: entry.entry.clone(),
                words: own.words(&one.spec).to_vec(),
                preview: Vec::new(),
            });
        }
    }
    Batch::new(jobs)
}

/// The runs of `vector2 NAME words`. `given` is the value of the entry option,
/// `words` are the other words.
///
/// # Errors
/// The entry does not exist, or an option that belongs to one entry is given for
/// several.
pub(super) fn named_jobs(
    found: &[Found],
    name: &str,
    entries: &[EntryKind],
    given: Option<&str>,
    words: Vec<String>,
) -> Result<Batch, String> {
    let command = found
        .iter()
        .find(|one| one.spec.name == name)
        .ok_or_else(|| format!("no module in use gives {name}"))?;
    let spec = &command.spec;
    let Some(option) = spec.entry.as_deref() else {
        return Ok(Batch::plain(Job { service: spec.service.clone(), words, ..Job::default() }));
    };
    let owns = |entry: &&EntryKind| found.iter().any(|one| one.spec.name == name && one.module == entry.kind);
    let owned: Vec<&EntryKind> = entries.iter().filter(owns).collect();
    let chosen: Vec<&EntryKind> = match given {
        Some(value) => vec![resolve(&owned, value).ok_or_else(|| unknown(option, value, &owned))?],
        None if spec.each => owned.clone(),
        None => vec![resolve(&owned, "").ok_or_else(|| unknown(option, "", &owned))?],
    };
    if chosen.is_empty() {
        return Err(format!("vector2 {name}: no section in vector.toml names a module of this command with kind"));
    }
    if chosen.len() > 1
        && let Some(one) = spec.one.iter().find(|one| words.iter().any(|word| is_option(word, one)))
    {
        return Err(format!(
            "{one} belongs to one database. Add {option} NAME, with one of: {}",
            names(&chosen)
        ));
    }
    let jobs: Vec<Job> = chosen
        .into_iter()
        .map(|entry| {
            // Each entry gets the words of the module that owns it.
            let own = found.iter().find(|one| one.spec.name == name && one.module == entry.kind);
            let own = own.map_or(spec, |one| &one.spec);
            Job {
                label: label(entry),
                service: own.service.clone(),
                entry: entry.entry.clone(),
                words: own.words.iter().chain(&words).cloned().collect(),
                preview: own.preview.clone(),
            }
        })
        .collect();
    let mut jobs = jobs;
    if spec.each {
        return Ok(Batch::new(jobs));
    }
    Ok(match jobs.pop() {
        Some(job) => Batch::plain(job),
        None => Batch::new(jobs),
    })
}

/// The entry that `value` names: its name, or the section's name for the section
/// itself (`db` for `[db]`).
fn resolve<'a>(owned: &[&'a EntryKind], value: &str) -> Option<&'a EntryKind> {
    let by_name = owned.iter().find(|entry| entry.entry == value);
    let by_section = owned.iter().find(|entry| entry.entry.is_empty() && entry.section == value);
    by_name.or(by_section).copied()
}

fn is_option(word: &str, option: &str) -> bool {
    word.strip_prefix(option).is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
}

fn names(entries: &[&EntryKind]) -> String {
    let shown: Vec<&str> = entries
        .iter()
        .map(|entry| if entry.entry.is_empty() { entry.section.as_str() } else { entry.entry.as_str() })
        .collect();
    shown.join(", ")
}

/// The text for an entry that no section sets. Names the ones that exist.
fn unknown(option: &str, value: &str, owned: &[&EntryKind]) -> String {
    let set = if owned.is_empty() {
        "none, no section names a module of this command".to_owned()
    } else {
        names(owned)
    };
    let which = if value.is_empty() {
        format!("{option} is not given, and there is no default section")
    } else {
        format!("{option} {value} is not in vector.toml")
    };
    format!("{which}. Names that exist: {set}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &[&str]) -> Vec<String> {
        text.iter().map(|word| (*word).to_owned()).collect()
    }

    fn found(module: &str, name: &str) -> Found {
        let spec = CommandSpec {
            name: name.into(),
            service: "db.command/1".into(),
            entry: Some("--database".into()),
            words: words(&["migrate"]),
            each: name == "migrate",
            one: words(&["--approve"]),
            preview: words(&["migrate", "--plan"]),
            start: words(&["start"]),
            ..CommandSpec::default()
        };
        Found { module: module.into(), spec }
    }

    fn entry(name: &str, kind: &str) -> EntryKind {
        EntryKind { section: "db".into(), entry: name.into(), kind: kind.into(), table: Default::default() }
    }

    fn runs(mut batch: Batch) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        while let Some((_, entry, words)) = batch.next_run() {
            out.push((entry, words));
            batch.done(0, "");
        }
        out
    }

    #[test]
    fn one_word_runs_for_every_entry_in_order() {
        let found = [found("postgres", "migrate"), found("sqlite", "migrate")];
        let entries = [entry("", "postgres"), entry("files", "sqlite"), entry("other", "redis")];
        let batch = named_jobs(&found, "migrate", &entries, None, words(&["--x"])).expect("jobs");
        let expected = words(&["migrate", "--x"]);
        assert_eq!(runs(batch), [(String::new(), expected.clone()), ("files".into(), expected)]);
        let start = runs(own_jobs(&found, &entries, Own::Start));
        assert_eq!(start.len(), 2);
        assert!(own_jobs(&found, &entries, Own::Dev).is_empty());
    }

    #[test]
    fn approve_needs_one_entry_and_the_section_name_picks_the_default() {
        let found = [found("postgres", "migrate")];
        let entries = [entry("", "postgres"), entry("logs", "postgres")];
        let approve = words(&["--approve", "abc"]);
        let error = named_jobs(&found, "migrate", &entries, None, approve.clone()).expect_err("which one");
        assert!(error.contains("db, logs"), "{error}");
        let batch = named_jobs(&found, "migrate", &entries, Some("db"), approve).expect("one");
        assert_eq!(runs(batch)[0].0, "");
        let error = named_jobs(&found, "migrate", &entries, Some("nope"), Vec::new()).expect_err("unknown");
        assert!(error.contains("Names that exist: db, logs"));
    }
}
