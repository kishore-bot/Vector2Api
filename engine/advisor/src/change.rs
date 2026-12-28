//! A proposed change: its place in the file, what it may not hold, and the check
//! of it in a copy. The check imports the app, so it runs the changed code; this
//! is why a change may only be plain code of the app.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use v2_studio_format::{Edit, Level, Problem};

use crate::answer::{Proposed, Replace};
use crate::files::{private, walk};
use crate::project::{Engine, Scratch};

const MOST_COPY: u64 = 64 << 20;
/// Modules that a change may import.
const IMPORTS: [&str; 10] = [
    "vector2", "features", "core", "typing", "dataclasses", "datetime", "decimal", "enum", "uuid",
    "collections",
];
/// Words that reach the computer. A change with one of them is not tried.
const REFUSED: [&str; 20] = [
    "exec", "eval", "compile", "open", "getattr", "setattr", "globals", "locals", "vars", "os",
    "sys", "subprocess", "shutil", "socket", "pathlib", "importlib", "builtins", "ctypes",
    "breakpoint", "coding",
];

/// Whether new text is plain code of the app.
pub(crate) fn harmless(text: &str) -> bool {
    if !text.is_ascii() || text.contains("__") {
        return false;
    }
    let words = |line: &str| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    text.split(['\n', '\r', ';']).all(|line| {
        let found = words(line);
        if found.iter().any(|word| REFUSED.contains(&word.as_str())) {
            return false;
        }
        match found.iter().position(|word| word == "import") {
            None => true,
            // `from X import ...` or `import X`: the first name after the word.
            Some(at) => {
                let from = found.first().is_some_and(|word| word == "from");
                let named = found.get(if from { 1 } else { at + 1 });
                let several = !from && line.contains(',');
                !several && named.is_some_and(|name| IMPORTS.contains(&name.as_str()))
            }
        }
    })
}

/// Line and column of a byte, both from 1, the column in characters.
fn place(text: &str, at: usize) -> (u32, u32) {
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    (line as u32, column as u32)
}

/// The edits of one change, and the whole new text of each file.
pub(crate) fn plan(
    change: &Proposed,
    files: &[(String, String)],
) -> Result<(Vec<Edit>, BTreeMap<String, String>), &'static str> {
    let mut edits = Vec::new();
    let mut spans: BTreeMap<&str, Vec<(usize, usize, &str)>> = BTreeMap::new();
    for Replace { file, find, replace } in &change.edits {
        // Only a file that was sent: the model has seen no other.
        let Some((name, text)) = files.iter().find(|one| one.0 == *file && one.0.ends_with(".py")) else {
            return Err("it changes a file that was not sent");
        };
        let mut found = text.match_indices(find.as_str()).map(|(at, _)| at);
        let (Some(at), None, false) = (found.next(), found.next(), find.is_empty()) else {
            return Err("its place in the file is not clear");
        };
        if !harmless(replace) {
            return Err("it holds code that could reach the computer, so it was not tried");
        }
        let (line, column) = place(text, at);
        let (end_line, end_column) = place(text, at + find.len());
        edits.push(Edit { file: name.clone(), line, column, end_line, end_column, new_text: replace.clone() });
        spans.entry(name).or_default().push((at, at + find.len(), replace));
    }
    let mut texts = BTreeMap::new();
    for (name, mut list) in spans {
        list.sort_unstable();
        if list.windows(2).any(|pair| pair[1].0 < pair[0].1) {
            return Err("its edits overlap");
        }
        let mut text = files.iter().find(|one| one.0 == name).map(|one| one.1.clone()).unwrap_or_default();
        for (from, to, new) in list.into_iter().rev() {
            text.replace_range(from..to, new);
        }
        // Also each new line as a whole: two harmless pieces may make one that is not.
        let old: BTreeSet<&str> = files.iter().filter(|one| one.0 == name).flat_map(|one| one.1.lines()).collect();
        let mut new_lines = text.lines().filter(|line| !old.contains(line));
        if !new_lines.all(|line| harmless(line) && !line.trim_end().ends_with('\\')) {
            return Err("it holds code that could reach the computer, so it was not tried");
        }
        texts.insert(name.to_owned(), text);
    }
    Ok((edits, texts))
}

/// A problem without its line numbers, which a change moves.
fn kind(problem: &Problem) -> (String, String) {
    let mut text = String::new();
    let mut after_colon = false;
    for c in problem.text.chars() {
        after_colon = c == ':' || (after_colon && c.is_ascii_digit());
        if !(after_colon && c.is_ascii_digit()) {
            text.push(c);
        }
    }
    (problem.code.clone(), text)
}

/// The target is gone, and nothing is wrong that was not wrong before. Else why not.
pub(crate) fn better(before: &[Problem], after: &[Problem], target: Option<&Problem>) -> Result<(), String> {
    let old: BTreeSet<_> = before.iter().map(kind).collect();
    // The copy has no key of the vault, on purpose, so what the check says of
    // secrets there is not from the change: it only touches `.py` files.
    let sealed = |code: &str| code.starts_with("setting.secrets.") || code.starts_with("setting.keys.");
    let mut new = after.iter().filter(|one| one.level != Level::Info && !sealed(&one.code));
    if let Some(new) = new.find(|one| !old.contains(&kind(one))) {
        return Err(format!("it brings a new problem: {} {}", new.code, new.text));
    }
    match target.filter(|target| after.iter().any(|one| kind(one) == kind(target))) {
        Some(target) => Err(format!("{} is still there after it", target.code)),
        None => Ok(()),
    }
}

fn copy(root: &Path, into: &Path) -> Result<(), String> {
    let mut all = 0;
    let mut files = walk(root);
    // Left out of `walk`, but the check reads the names in it. Its values are sealed.
    let secrets = root.join("secrets.toml");
    if secrets.is_file() {
        files.push(("secrets.toml".to_owned(), secrets));
    }
    for (name, path) in files {
        debug_assert!(name == "secrets.toml" || !private(&name));
        all += std::fs::metadata(&path).map_or(0, |found| found.len());
        if all > MOST_COPY {
            return Err("the project is too large to copy".into());
        }
        let to = into.join(&name);
        let made = to.parent().map_or(Ok(()), std::fs::create_dir_all);
        made.and_then(|()| std::fs::copy(path, to)).map_err(|error| format!("cannot copy {name}: {error}"))?;
    }
    Ok(())
}

/// Applies the new texts to a copy and checks it.
pub(crate) fn passes(
    root: &Path,
    engine: &Engine<'_>,
    texts: &BTreeMap<String, String>,
    before: &[Problem],
    target: Option<&Problem>,
) -> Result<(), String> {
    let scratch = Scratch::new()?;
    copy(root, &scratch.0)?;
    for (name, text) in texts {
        std::fs::write(scratch.0.join(name), text).map_err(|error| error.to_string())?;
    }
    let after = engine.check(&scratch.0, true)?;
    better(before, &after, target).map_err(|why| format!("it did not pass `vector2 check`: {why}"))
}

#[cfg(test)]
mod tests {
    use super::{harmless, plan};
    use crate::answer::{Proposed, Replace};

    #[test]
    fn code_that_reaches_the_computer_is_not_tried() {
        for bad in [
            "import os", "from os import system", "x = eval(y)", "open('a')", "().__class__",
            "import typing, subprocess", "x = 1; import socket", "# coding: utf-7", "\u{ff45}val(1)",
        ] {
            assert!(!harmless(bad), "{bad}");
        }
        for good in ["from vector2 import unit", "import typing", "def mine(self, id: int) -> str:\n    return self.opened"] {
            assert!(harmless(good), "{good}");
        }
    }

    #[test]
    fn only_a_sent_file_and_one_clear_place() {
        let files = vec![("a.py".to_owned(), "x = 1\ny = 1\n".to_owned())];
        let change = |file: &str, find: &str| Proposed {
            n: 0,
            title: "t".into(),
            edits: vec![Replace { file: file.into(), find: find.into(), replace: "2".into() }],
        };
        let (edits, texts) = plan(&change("a.py", "y = 1"), &files).unwrap();
        assert_eq!((edits[0].line, edits[0].column, edits[0].end_column), (2, 1, 6));
        assert_eq!(texts["a.py"], "x = 1\n2\n");
        // `ev` and `al` are each harmless.
        let split = Proposed {
            n: 0,
            title: "t".into(),
            edits: [("x = 1", "x = ev"), ("\ny", "al(z)\ny")]
                .map(|(find, replace)| Replace { file: "a.py".into(), find: find.into(), replace: replace.into() })
                .into(),
        };
        assert!(plan(&split, &files).is_err());
        for (file, find) in [("b.py", "y = 1"), ("../a.py", "y = 1"), ("a.py", "= 1"), ("a.py", "z"), ("a.py", "")] {
            assert!(plan(&change(file, find), &files).is_err(), "{file} {find}");
        }
    }
}
