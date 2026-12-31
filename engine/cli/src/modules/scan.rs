//! Finds the code of the app that imports a module: `vector2.NAME` or
//! `from vector2 import NAME`. Used before a remove, which must refuse then.

use std::fs;
use std::path::Path;

/// Folders that are not the app's own code.
const SKIP: [&str; 6] = [".venv", "venv", "__pycache__", "node_modules", "target", "dist"];

/// Every `file.py:line` that imports the module, relative to `folder`.
pub fn imports(folder: &Path, name: &str) -> Vec<String> {
    let mut found = Vec::new();
    walk(folder, folder, name, &mut found);
    found.sort();
    found
}

fn walk(root: &Path, dir: &Path, name: &str, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file = entry.file_name();
        let file = file.to_string_lossy();
        if path.is_dir() {
            if !file.starts_with('.') && !SKIP.contains(&&*file) {
                walk(root, &path, name, found);
            }
        } else if file.ends_with(".py") {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let shown = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            found.extend(lines_that_import(&text, name).into_iter().map(|at| format!("{shown}:{at}")));
        }
    }
}

/// The lines, from 1, that import the module. `from vector2 import (` goes on until
/// its `)`, and a line that ends with `\` goes on in the next one.
fn lines_that_import(text: &str, name: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut open: Option<char> = None;
    for (at, line) in text.lines().enumerate() {
        let code = line.split('#').next().unwrap_or_default().trim();
        let many = code.strip_prefix("from ").and_then(|rest| {
            let (from, names) = rest.trim_start().split_once(" import")?;
            (from.trim_end() == "vector2").then(|| names.trim_start())
        });
        let names = match (many, open) {
            (Some(names), _) => names,
            (None, Some(_)) => code,
            (None, None) => {
                if imports_module(line, name) {
                    found.push(at + 1);
                }
                continue;
            }
        };
        let plain = names.trim_matches(['(', ')', '\\', ' ', '\t']);
        if plain.split(',').any(|item| item.split_whitespace().next() == Some(name)) {
            found.push(at + 1);
        }
        open = match open.or(names.starts_with('(').then_some(')')) {
            Some(')') if !names.contains(')') => Some(')'),
            _ => names.ends_with('\\').then_some('\\'),
        };
    }
    found
}

/// One line of code: does it import `vector2.NAME`?
pub fn imports_module(line: &str, name: &str) -> bool {
    let line = line.trim_start();
    for start in ["from ", "import "] {
        let Some(rest) = line.strip_prefix(start) else {
            continue;
        };
        let dotted = format!("vector2.{name}");
        if let Some(after) = rest.strip_prefix(dotted.as_str())
            && (after.is_empty() || after.starts_with([' ', '\t', '.', ',', ':']))
        {
            return true;
        }
        if start == "from "
            && let Some(names) = rest.strip_prefix("vector2 import ")
        {
            let names = names.trim_start_matches('(');
            return names.split(',').any(|item| item.split_whitespace().next() == Some(name));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{imports_module, lines_that_import};

    #[test]
    fn an_import_over_several_lines_is_found() {
        let text = "from vector2 import (\n    db,  # rows\n    csv as c,\n)\nfrom vector2 import db, \\\n    csv\ncsv = 1\nfrom other import (\n    csv,\n)\n";
        assert_eq!(lines_that_import(text, "csv"), [3, 6]);
        assert_eq!(lines_that_import(text, "db"), [2, 5]);
        assert_eq!(lines_that_import("import vector2.csv\n", "csv"), [1]);
        assert!(lines_that_import("# from vector2 import csv\n", "csv").is_empty());
    }

    #[test]
    fn recognises_the_ways_to_import_a_module() {
        assert!(imports_module("from vector2.csv import read", "csv"));
        assert!(imports_module("    import vector2.csv", "csv"));
        assert!(imports_module("from vector2 import db, csv", "csv"));
        assert!(imports_module("from vector2 import (csv as c)", "csv"));
        assert!(!imports_module("from vector2.csvfile import x", "csv"));
        assert!(!imports_module("# import vector2.csv", "csv"));
        assert!(!imports_module("from vector2 import csvfile", "csv"));
    }
}
