//! One file from its old text to its new one: clean, order, lay out, and each
//! step is checked. Anything doubtful refuses the whole file.

use std::collections::HashMap;
use std::path::Path;

use crate::gate::{Gate, Kept};
use crate::ruff::{self, Change, Facts, Finding, Rules, Style};

/// The most fixes one file takes, and the most rounds until the text rests.
const MOST_FIXES: usize = 500;
const MOST_ROUNDS: usize = 3;

/// A new text that passed every check. Only `format` makes one, and only one of
/// these can be written.
pub struct Done {
    text: String,
    kept: Vec<Kept>,
    unsorted: Option<&'static str>,
}

impl Done {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Unused imports that stay, with the reason.
    pub fn kept(&self) -> &[Kept] {
        &self.kept
    }

    /// Why the imports are not sorted.
    pub fn unsorted(&self) -> Option<&'static str> {
        self.unsorted
    }
}

/// Why the order of these imports may matter.
fn order_matters(path: &str, facts: &Facts) -> Option<&'static str> {
    // `__init__.py` runs its imports in the order it has: others count on it.
    if path.ends_with("__init__.py") {
        return Some("others count on the order in __init__.py");
    }
    let mut bound: HashMap<&str, (&str, Option<&str>)> = HashMap::new();
    for import in &facts.imports {
        if import.member.as_deref() == Some("*") {
            return Some("`import *` lets a later name hide an earlier one");
        }
        let plain = import.member.is_none() && import.alias.is_none();
        let from = if plain { import.bound() } else { import.module.as_str() };
        let target = (from, import.member.as_deref());
        if bound.insert(import.bound(), target).is_some_and(|old| old != target) {
            return Some("two imports give the same name");
        }
        let given = import.module == "__future__" || import.alias.is_some() && import.alias == import.member;
        if !given && !facts.words.contains(import.bound()) {
            return Some("an import that nothing reads may be there for what it does");
        }
    }
    None
}

struct Job<'a> {
    root: &'a Path,
    file: &'a Path,
    gate: Gate<'a>,
    style: Style,
}

impl Job<'_> {
    fn findings(&self, source: &str, rules: Rules) -> Result<Vec<Finding>, String> {
        ruff::findings(self.root, self.file, source, rules, self.style.line)
    }

    /// Whether the fix of ruff is one that may be taken.
    fn take(&self, source: &str, finding: &Finding) -> Result<Option<String>, Kept> {
        if finding.changes.is_empty() {
            return Ok(None);
        }
        if finding.code == "PIE790" && !only_pass(source, &finding.changes) {
            return Ok(None);
        }
        let Some(next) = ruff::apply(source, &finding.changes) else { return Ok(None) };
        let (Ok(before), Ok(after)) = (ruff::facts(source), ruff::facts(&next)) else { return Ok(None) };
        if after.comments.len() < before.comments.len() {
            return Ok(None);
        }
        // Without the `f` a text that stands alone would become a docstring.
        if finding.code == "F541" && before.bare.contains(&finding.start) {
            return Ok(None);
        }
        let removed = self.gate.judge(&before, &after)?;
        Ok(ruff::same_after_cleaning(source, &next, &removed).then_some(next))
    }

    /// Takes one fix at a time, until no fix is left that may be taken.
    fn clean(&self, mut source: String, kept: &mut Vec<Kept>, unsorted: &mut Option<&'static str>) -> Result<String, String> {
        for _ in 0..MOST_FIXES {
            let mut next = None;
            for finding in self.findings(&source, Rules::Clean)? {
                match self.take(&source, &finding) {
                    Ok(Some(text)) => {
                        next = Some(text);
                        break;
                    }
                    Ok(None) if finding.code == "F401" => {
                        keep(kept, Kept { name: named(&finding.message), why: "ruff has no safe way to remove it" });
                    }
                    Ok(None) => {}
                    Err(why) => keep(kept, why),
                }
            }
            match next {
                Some(text) => source = text,
                None => break,
            }
        }
        let order = self.findings(&source, Rules::Order)?;
        if !order.is_empty() {
            *unsorted = order_matters(self.gate.path, &ruff::facts(&source)?);
        }
        if unsorted.is_some() {
            return Ok(source);
        }
        let mut sorted = source.clone();
        for finding in order.iter().rev() {
            if let Some(next) = ruff::apply(&sorted, &finding.changes) {
                sorted = next;
            }
        }
        // Sorting can also drop a double import: the gate judges that too.
        if self.gate.judge(&ruff::facts(&source)?, &ruff::facts(&sorted)?).is_err() {
            *unsorted = Some("sorting them would drop one that must stay");
            return Ok(source);
        }
        Ok(sorted)
    }

    fn round(&self, source: &str, kept: &mut Vec<Kept>, unsorted: &mut Option<&'static str>) -> Result<String, String> {
        let cleaned = self.clean(source.to_owned(), kept, unsorted)?;
        let before = ruff::facts(source)?;
        let after = ruff::facts(&cleaned)?;
        let removed = self
            .gate
            .judge(&before, &after)
            .map_err(|one| format!("{} would be removed although {}", one.name, one.why))?;
        if !ruff::same_after_cleaning(source, &cleaned, &removed) {
            return Err("cleaning it would change what the code does".to_owned());
        }
        let laid = ruff::layout(&cleaned, self.style)?;
        if !ruff::same_after_layout(&cleaned, &laid) {
            return Err("laying it out would change what the code does".to_owned());
        }
        let mut comments = ruff::facts(&laid)?.comments;
        for comment in &before.comments {
            let Some(at) = comments.iter().position(|one| one == comment) else {
                return Err("a comment would be lost".to_owned());
            };
            comments.swap_remove(at);
        }
        Ok(laid)
    }
}

fn keep(kept: &mut Vec<Kept>, one: Kept) {
    if !kept.iter().any(|old| old.name == one.name) {
        kept.push(one);
    }
}

/// `os` of "`os` imported but unused".
fn named(message: &str) -> String {
    message.split('`').nth(1).unwrap_or(message).to_owned()
}

/// The rule of ruff also takes `...`, which says something to a reader.
fn only_pass(source: &str, changes: &[Change]) -> bool {
    changes.iter().all(|change| {
        source.get(change.start..change.end).is_some_and(|gone| {
            let gone = gone.trim().trim_end_matches(';').trim();
            gone == "pass"
        })
    })
}

/// The new text of one file. `path` is relative to `root`, with `/`.
///
/// # Errors
/// Why the file is left as it is.
pub fn format(root: &Path, gate: Gate<'_>, style: Style, source: &str) -> Result<Done, String> {
    let mark = source.starts_with('\u{feff}');
    let mut text = source.strip_prefix('\u{feff}').unwrap_or(source).to_owned();
    let file = root.join(gate.path);
    let job = Job { root, file: &file, gate, style };
    let mut kept = Vec::new();
    let mut unsorted = None;
    for _ in 0..MOST_ROUNDS {
        let next = job.round(&text, &mut kept, &mut unsorted)?;
        if next == text {
            if mark {
                text.insert(0, '\u{feff}');
            }
            return Ok(Done { text, kept, unsorted });
        }
        text = next;
    }
    Err("the text does not come to rest: a second run would change it again".to_owned())
}
