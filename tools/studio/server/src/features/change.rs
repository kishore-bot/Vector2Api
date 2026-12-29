//! The one gate for every change of a file: quick fix, Fix, Apply and Ignore.
//! A change is made only to the text that was checked, saved, and inside the
//! project.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::{Value, json};
use v2_studio_format::{Edit, Problem};

use crate::lsp::documents::{Documents, position};
use crate::lsp::uri;
use crate::project::files::inside;

/// A larger file is not changed.
const MOST: u64 = 2 << 20;

/// The text of a file without the mark some editors put first.
pub fn read(path: &Path) -> Option<String> {
    let small = std::fs::metadata(path).is_ok_and(|found| found.len() < MOST);
    let text = small.then(|| std::fs::read_to_string(path).ok()).flatten()?;
    Some(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

/// The files that the last check named, as it saw them.
#[derive(Debug, Default)]
pub struct Checked(HashMap<PathBuf, String>);

impl Checked {
    /// `started`: when the check began. A file that was written later may not
    /// be what was checked, so it is left out and nothing is offered for it.
    pub fn after(root: &Path, problems: &[Problem], started: Option<SystemTime>) -> Self {
        let mut texts = HashMap::new();
        let Some(started) = started else {
            return Self(texts);
        };
        for problem in problems {
            let edits = problem.fix.iter().chain(&problem.ideas).flat_map(|fix| &fix.edits);
            let places = problem.at.iter().map(|at| &at.file);
            for name in places.chain(edits.map(|edit| &edit.file)) {
                let Some(path) = inside(root, name).filter(|path| !texts.contains_key(path)) else {
                    continue;
                };
                let written = std::fs::metadata(&path).and_then(|found| found.modified());
                if written.is_ok_and(|written| written <= started)
                    && let Some(text) = read(&path)
                {
                    texts.insert(path, text);
                }
            }
        }
        Self(texts)
    }

    pub fn holds(&self, path: &Path) -> bool {
        self.0.keys().any(|one| uri::same(one, path))
    }

    pub fn text(&self, path: &Path) -> Option<&str> {
        self.0.get(path).map(String::as_str)
    }
}

/// Why a change is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    Outside,
    Stale,
    Unsaved,
    Broken,
}

impl Blocked {
    pub fn text(self) -> &'static str {
        match self {
            Self::Outside => "It would change a file outside the project.",
            Self::Stale => "The file changed since the check. Save it, and the check runs again.",
            Self::Unsaved => "The file has changes that are not saved. Save it first.",
            Self::Broken => "Its edits do not fit the file.",
        }
    }
}

/// One line of a diff: ` `, `-`, `+` or `@`.
pub type Line = (char, String);

/// What to do with one file. The editor gets `uri`, `expect` and `edits`.
#[derive(Debug, Serialize)]
pub struct FileChange {
    pub uri: String,
    /// The whole text that the edits fit. The editor compares it once more.
    pub expect: String,
    pub edits: Vec<Value>,
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub diff: Vec<Line>,
}

/// The byte of a line and column, both from 1. None: there is no such place.
fn offset(text: &str, line: u32, column: u32) -> Option<usize> {
    let mut start = 0;
    for _ in 1..line.max(1) {
        start += text[start..].find('\n')? + 1;
    }
    let found = text[start..].split('\n').next()?.trim_end_matches('\r');
    let before = column.saturating_sub(1) as usize;
    let ends = found.char_indices().map(|(at, _)| at).chain([found.len()]);
    ends.into_iter().nth(before).map(|at| start + at)
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |end| at + end)
}

/// The changed lines with two around them. `edits` are in order and apart.
fn diff(text: &str, edits: &[(usize, usize, &str)]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut at = 0;
    while at < edits.len() {
        let from = line_start(text, edits[at].0);
        let mut to = line_end(text, edits[at].1);
        let mut last = at + 1;
        while last < edits.len() && edits[last].0 <= to {
            to = to.max(line_end(text, edits[last].1));
            last += 1;
        }
        let mut new = String::new();
        let mut done = from;
        for (start, end, put) in &edits[at..last] {
            new.push_str(&text[done..*start]);
            new.push_str(put);
            done = *end;
        }
        new.push_str(&text[done..to]);
        let number = text[..from].matches('\n').count() + 1;
        lines.push(('@', format!("line {number}")));
        let mut before: Vec<&str> = text[..from].lines().rev().take(2).collect();
        before.reverse();
        lines.extend(before.iter().map(|line| (' ', (*line).to_owned())));
        // A pure insert of whole lines takes no line away.
        let old = &text[from..to];
        let kept = new.ends_with(old) && new[..new.len() - old.len()].ends_with('\n');
        if kept {
            lines.extend(new[..new.len() - old.len()].lines().map(|line| ('+', line.to_owned())));
            lines.push((' ', old.trim_end_matches('\r').to_owned()));
        } else {
            lines.extend(old.lines().map(|line| ('-', line.to_owned())));
            lines.extend(new.lines().map(|line| ('+', line.to_owned())));
        }
        let after = text.get(to + 1..).unwrap_or_default().lines().take(2);
        lines.extend(after.map(|line| (' ', line.to_owned())));
        at = last;
    }
    lines
}

/// Every file of the edits, or the reason why none of them may be changed.
pub fn plan(
    root: &Path,
    documents: &Documents,
    checked: &Checked,
    edits: &[Edit],
) -> Result<Vec<FileChange>, Blocked> {
    if edits.is_empty() {
        return Err(Blocked::Broken);
    }
    let mut files: BTreeMap<&str, Vec<&Edit>> = BTreeMap::new();
    for edit in edits {
        files.entry(&edit.file).or_default().push(edit);
    }
    let mut all = Vec::new();
    for (name, edits) in files {
        let path = inside(root, name).ok_or(Blocked::Outside)?;
        let text = read(&path).ok_or(Blocked::Stale)?;
        if checked.text(&path) != Some(text.as_str()) {
            return Err(Blocked::Stale);
        }
        if documents.unsaved(&path) {
            return Err(Blocked::Unsaved);
        }
        // The editor would count these as ends of lines, the check does not.
        if text.contains(['\u{2028}', '\u{2029}']) {
            return Err(Blocked::Broken);
        }
        let mut spans = Vec::new();
        for edit in &edits {
            let start = offset(&text, edit.line, edit.column).ok_or(Blocked::Broken)?;
            let end = offset(&text, edit.end_line, edit.end_column).ok_or(Blocked::Broken)?;
            if end < start {
                return Err(Blocked::Broken);
            }
            spans.push((start, end, edit.new_text.as_str()));
        }
        spans.sort_by_key(|span| (span.0, span.1));
        if spans.windows(2).any(|two| two[1].0 < two[0].1 || two[1].0 == two[0].0) {
            return Err(Blocked::Broken);
        }
        let changes = edits.iter().map(|edit| {
            json!({
                "range": {
                    "start": position(Some(&text), edit.line, edit.column),
                    "end": position(Some(&text), edit.end_line, edit.end_column),
                },
                "newText": edit.new_text,
            })
        });
        let changes = changes.collect();
        let diff = diff(&text, &spans);
        all.push(FileChange {
            uri: uri::from_path(&path),
            expect: text,
            edits: changes,
            name: name.to_owned(),
            diff,
        });
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use v2_studio_format::{Check, Edit};

    use super::{Blocked, Checked, plan};
    use crate::lsp::documents::Documents;

    fn edit(file: &str, line: u32, column: u32, end: u32, new: &str) -> Edit {
        Edit {
            file: file.into(),
            line,
            column,
            end_line: line,
            end_column: end,
            new_text: new.into(),
        }
    }

    #[test]
    fn a_changed_file_is_not_changed_again() {
        let root = std::env::temp_dir().join(format!("v2-studio-change-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("app.py"), "abc\ndef\n").expect("file");
        let text = r#"{"format":1,"problems":[{"level":"warning","text":"a",
          "at":{"file":"app.py","line":1,"column":1}}]}"#;
        let check: Check = serde_json::from_str(text).expect("sample");
        let later = SystemTime::now() + Duration::from_secs(5);
        let checked = Checked::after(&root, &check.problems, Some(later));
        let documents = Documents::default();
        let edits = [edit("app.py", 2, 1, 2, "D")];
        let made = plan(&root, &documents, &checked, &edits).expect("offered");
        assert_eq!(made[0].diff[2], ('-', "def".to_owned()));
        assert_eq!(made[0].diff[3], ('+', "Def".to_owned()));
        for bad in [edit("app.py", 9, 1, 1, "x"), edit("app.py", 1, 9, 9, "x")] {
            assert_eq!(plan(&root, &documents, &checked, &[bad]).err(), Some(Blocked::Broken));
        }
        let out = [edit("../app.py", 1, 1, 1, "x")];
        assert_eq!(plan(&root, &documents, &checked, &out).err(), Some(Blocked::Outside));
        std::fs::write(root.join("app.py"), "other\n").expect("file");
        assert_eq!(plan(&root, &documents, &checked, &edits).err(), Some(Blocked::Stale));
        let before = SystemTime::now() - Duration::from_secs(60);
        let stale = Checked::after(&root, &check.problems, Some(before));
        assert_eq!(plan(&root, &documents, &stale, &edits).err(), Some(Blocked::Stale));
    }
}
