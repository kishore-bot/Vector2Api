//! "Ignore with a reason": the comment `# vector2: allow CODE REASON` above the
//! line. It is offered only where the engine reads that comment
//! (`engine/python/src/circles`, `silenced`): warnings about circles.

use v2_studio_format::{Edit, Level, Problem};

use super::change::{FileChange, plan};
use super::suggestions::Known;

const CODES: [&str; 6] = [
    "circle.events",
    "circle.jobs",
    "circle.imports",
    "circle.services",
    "circle.models",
    "circle.cascade",
];

/// An error is never silenced.
pub fn known(problem: &Problem) -> bool {
    problem.level == Level::Warning && CODES.contains(&&*problem.code)
}

/// One clean line that says why.
pub fn reason(text: &str) -> Result<&str, &'static str> {
    let text = text.trim();
    let strange = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if text.is_empty() {
        Err("Not ignored: write why this is fine.")
    } else if text.contains(strange) || text.chars().count() > 200 {
        Err("Not ignored: the reason is one line of at most 200 characters.")
    } else {
        Ok(text)
    }
}

pub fn change(
    known_app: &Known<'_>,
    problem: &Problem,
    why: &str,
) -> Result<Vec<FileChange>, &'static str> {
    let why = reason(why)?;
    let at = problem.at.as_ref().filter(|_| known(problem));
    let at = at.ok_or("Not ignored: this problem cannot be allowed by a comment.")?;
    let path = crate::project::files::inside(known_app.root, &at.file);
    let text = path.as_deref().and_then(|path| known_app.checked.text(path));
    let text = text.ok_or("Not ignored: the file changed since the check. Save it first.")?;
    let number = (at.line as usize).checked_sub(1).ok_or("Not ignored: there is no line.")?;
    let line = text.lines().nth(number).ok_or("Not ignored: there is no such line.")?;
    let above = number.checked_sub(1).and_then(|above| text.lines().nth(above));
    if above.is_some_and(|above| above.ends_with('\\')) {
        return Err("Not ignored: the line above goes on here. Write the comment by hand.");
    }
    let indent: String = line.chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let edit = Edit {
        file: at.file.clone(),
        line: at.line,
        column: 1,
        end_line: at.line,
        end_column: 1,
        new_text: format!("{indent}# vector2: allow {} {why}{end}", problem.code),
    };
    plan(known_app.root, known_app.documents, known_app.checked, &[edit])
        .map_err(|blocked| blocked.text())
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Check;

    use super::{known, reason};

    #[test]
    fn only_known_warnings_and_one_clean_line() {
        let text = r#"{"format":1,"problems":[
          {"code":"circle.events","level":"warning","text":"a"},
          {"code":"circle.models","level":"error","text":"b"},
          {"code":"personal.unmarked","level":"warning","text":"c"},
          {"code":"circle.objects","level":"warning","text":"d"}]}"#;
        let check: Check = serde_json::from_str(text).expect("sample");
        let found: Vec<bool> = check.problems.iter().map(known).collect();
        assert_eq!(found, [true, false, false, false]);
        assert_eq!(reason("  ends after one "), Ok("ends after one"));
        for bad in ["", "   ", "a\nimport os", "a\rb", "a\u{2028}b"] {
            assert!(reason(bad).is_err(), "{bad:?}");
        }
    }
}
