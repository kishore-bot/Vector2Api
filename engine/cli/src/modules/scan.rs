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
            for (at, line) in text.lines().enumerate() {
                if imports_module(line, name) {
                    found.push(format!("{shown}:{}", at + 1));
                }
            }
        }
    }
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
    use super::imports_module;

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
