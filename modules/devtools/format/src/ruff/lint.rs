//! The rules of ruff that are safe to apply, and two that are only said.

use std::path::Path;

use ruff_db::diagnostic::Diagnostic;
use ruff_diagnostics::Applicability;
use ruff_linter::line_width::LineLength;
use ruff_linter::linter::{ParseSource, lint_only};
use ruff_linter::registry::Rule;
use ruff_linter::rules::isort::categorize::{ImportSection, ImportType, KnownModules};
use ruff_linter::settings::{LinterSettings, TargetVersion, flags};
use ruff_linter::source_kind::SourceKind;
use ruff_python_ast::{PySourceType, PythonVersion};
use ruff_text_size::Ranged;
use rustc_hash::FxHashMap;

/// Which rules run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rules {
    /// Unused imports, the same import twice, `pass` and f-strings.
    Clean,
    /// The order of imports.
    Order,
    /// Unused variables: said, never applied.
    Variables,
}

/// One replaced piece of the text, as byte offsets.
#[derive(Debug, Clone)]
pub struct Change {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub code: String,
    pub message: String,
    pub start: usize,
    /// The fix of ruff. Empty when it has none that may be used.
    pub changes: Vec<Change>,
}

fn settings(root: &Path, rules: Rules, line: u16) -> Result<LinterSettings, String> {
    let selected: &[Rule] = match rules {
        Rules::Clean => &[
            Rule::UnusedImport,
            Rule::RedefinedWhileUnused,
            Rule::FStringMissingPlaceholders,
            Rule::UnnecessaryPlaceholder,
        ],
        Rules::Order => &[Rule::UnsortedImports],
        Rules::Variables => &[Rule::UnusedVariable],
    };
    let mut settings = LinterSettings::new(root);
    settings.rules = selected.iter().copied().collect();
    settings.line_length = LineLength::try_from(line).map_err(|_| format!("line = {line} is too large"))?;
    settings.unresolved_target_version = TargetVersion(Some(PythonVersion::PY315));
    settings.src = vec![root.to_path_buf(), root.join("src")];
    // `vector2` has a section of its own, between the others and your own.
    let mut user = FxHashMap::default();
    let pattern = "vector2".parse().map_err(|_| "vector2 is no pattern".to_owned())?;
    user.insert("vector2".to_owned(), vec![pattern]);
    settings.isort.known_modules = KnownModules::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), user);
    settings.isort.section_order = vec![
        ImportSection::Known(ImportType::Future),
        ImportSection::Known(ImportType::StandardLibrary),
        ImportSection::Known(ImportType::ThirdParty),
        ImportSection::UserDefined("vector2".to_owned()),
        ImportSection::Known(ImportType::FirstParty),
        ImportSection::Known(ImportType::LocalFolder),
    ];
    Ok(settings)
}

fn finding(diagnostic: &Diagnostic, rules: Rules) -> Option<Finding> {
    let range = diagnostic.range()?;
    let changes = diagnostic
        .fix()
        // An unused variable is only offered, so any fix of it may be shown.
        .filter(|fix| rules == Rules::Variables || fix.applicability() == Applicability::Safe)
        .map(|fix| {
            fix.edits()
                .iter()
                .map(|edit| Change {
                    start: edit.start().to_usize(),
                    end: edit.end().to_usize(),
                    text: edit.content().unwrap_or("").to_owned(),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Finding {
        code: diagnostic.secondary_code_or_id().to_owned(),
        message: diagnostic.concise_message().to_string(),
        start: range.start().to_usize(),
        changes,
    })
}

/// What the rules find. `# noqa` is obeyed.
///
/// # Errors
/// The text is not valid Python.
pub fn findings(root: &Path, file: &Path, source: &str, rules: Rules, line: u16) -> Result<Vec<Finding>, String> {
    let settings = settings(root, rules, line)?;
    let kind = SourceKind::Python { code: source.to_owned(), is_stub: false };
    let result = lint_only(file, None, &settings, flags::Noqa::Enabled, &kind, PySourceType::Python, ParseSource::None);
    if result.has_invalid_syntax() {
        return Err("it is not valid Python".to_owned());
    }
    Ok(result.diagnostics.iter().filter_map(|one| finding(one, rules)).collect())
}

/// The text with the changes. None when they overlap or cut a character.
pub fn apply(source: &str, changes: &[Change]) -> Option<String> {
    let mut sorted: Vec<&Change> = changes.iter().collect();
    sorted.sort_by_key(|change| (change.start, change.end));
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for change in sorted {
        if change.start < at {
            return None;
        }
        out.push_str(source.get(at..change.start)?);
        out.push_str(&change.text);
        at = change.end;
    }
    out.push_str(source.get(at..)?);
    Some(out)
}
