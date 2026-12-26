//! Problems of `check` as diagnostics of the editor, and their quick fixes.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use v2_studio_format::{Level, Problem};

use crate::lsp::documents::{Documents, position};
use crate::lsp::uri;
use crate::project::files::inside;

/// The address of a file of the project, and its text.
fn file(root: &Path, documents: &Documents, name: &str) -> Option<(String, Option<String>)> {
    let path = inside(root, name)?;
    let text = documents.of_file(&path);
    Some((uri::from_path(&path), text))
}

fn range(text: Option<&str>, problem: &Problem) -> Value {
    let Some(at) = &problem.at else {
        return json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
    };
    let start = position(text, at.line, at.column.max(1));
    let end = position(text, at.line, 4096);
    let end = if text.is_some() { end } else { start.clone() };
    json!({"start": start, "end": end})
}

/// By address. A problem without a usable file goes to `vector.toml`.
pub fn diagnostics(
    root: &Path,
    documents: &Documents,
    problems: &[Problem],
) -> BTreeMap<String, Vec<Value>> {
    let mut all: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (number, problem) in problems.iter().enumerate() {
        let found = problem
            .at
            .as_ref()
            .and_then(|at| file(root, documents, &at.file));
        let (address, text) =
            found.unwrap_or_else(|| (uri::from_path(&root.join("vector.toml")), None));
        let severity = match problem.level {
            Level::Error | Level::Unknown => 1,
            Level::Warning => 2,
            Level::Info => 3,
        };
        let message = match &problem.fix {
            Some(fix) => format!("{}\n{}", problem.text, fix.text),
            None => problem.text.clone(),
        };
        all.entry(address).or_default().push(json!({
            "range": range(text.as_deref(), problem),
            "severity": severity,
            "code": problem.code,
            "source": "vector2",
            "message": message,
            "data": number,
        }));
    }
    all
}

/// Quick fixes for the problems of `address` that touch the lines `from..=to`.
/// A fix with an edit outside the project is not offered at all.
pub fn actions(
    root: &Path,
    documents: &Documents,
    problems: &[Problem],
    address: &str,
    (from, to): (u32, u32),
) -> Vec<Value> {
    let Some(shown) = Documents::path(address) else {
        return Vec::new();
    };
    let mut all = Vec::new();
    for problem in problems {
        let (Some(at), Some(fix)) = (&problem.at, &problem.fix) else {
            continue;
        };
        let line = at.line.saturating_sub(1);
        let here = inside(root, &at.file).is_some_and(|path| uri::same(&path, &shown));
        if !here || line < from || line > to || fix.edits.is_empty() {
            continue;
        }
        let mut changes: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let complete = fix.edits.iter().all(|edit| {
            let unsaved = inside(root, &edit.file).is_none_or(|path| documents.unsaved(&path));
            let Some((target, text)) = file(root, documents, &edit.file).filter(|_| !unsaved)
            else {
                return false;
            };
            changes.entry(target).or_default().push(json!({
                "range": {
                    "start": position(text.as_deref(), edit.line, edit.column),
                    "end": position(text.as_deref(), edit.end_line, edit.end_column),
                },
                "newText": edit.new_text,
            }));
            true
        });
        if complete {
            all.push(json!({"title": fix.text, "kind": "quickfix", "edit": {"changes": changes}}));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Check;

    use super::{actions, diagnostics};
    use crate::lsp::documents::Documents;
    use crate::lsp::uri;

    #[test]
    fn a_fix_outside_the_project_is_not_offered() {
        let root = std::env::temp_dir().join(format!("v2-studio-fix-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("folder");
        std::fs::write(root.join("app.py"), "abc\n").expect("file");
        let text = r#"{"format":1,"problems":[
          {"level":"error","text":"a","at":{"file":"app.py","line":1,"column":1},"fix":{"text":"ok","edits":[
            {"file":"app.py","line":1,"column":1,"end_line":1,"end_column":2,"new_text":"x"}]}},
          {"level":"error","text":"b","at":{"file":"app.py","line":1,"column":1},"fix":{"text":"bad","edits":[
            {"file":"../out.py","line":1,"column":1,"end_line":1,"end_column":1,"new_text":"x"}]}}]}"#;
        let check: Check = serde_json::from_str(&text.replace('\n', " ")).expect("sample");
        let documents = Documents::default();
        let address = uri::from_path(&root.join("app.py"));
        let fixes = actions(&root, &documents, &check.problems, &address, (0, 0));
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0]["title"], "ok");
        assert_eq!(
            diagnostics(&root, &documents, &check.problems)[&address].len(),
            2
        );
        let mut changed = Documents::default();
        changed.set(address.clone(), "new line\nabc\n".into());
        assert!(actions(&root, &changed, &check.problems, &address, (0, 0)).is_empty());
    }
}
