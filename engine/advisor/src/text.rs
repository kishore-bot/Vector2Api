//! The answer of `advise` for a terminal.

use v2_studio_format::Advise;

/// Problem texts come from the app and the model: a terminal gets no control codes.
fn plain(text: &str) -> String {
    text.chars().filter(|c| *c == '\n' || !c.is_control()).collect()
}

/// `looked`: the app was checked, so no problem is an answer too.
pub(crate) fn told(answer: &Advise, looked: bool) -> String {
    let mut out = Vec::new();
    if let Some(sent) = &answer.sent {
        out.push(sent.clone());
        out.push("\nNothing was sent.".into());
    } else {
        for one in &answer.problems {
            let problem = &one.problem;
            let at = problem.at.as_ref().map_or_else(String::new, |at| format!("{}:{}: ", at.file, at.line));
            out.push(format!("{at}{}: {}", problem.code, plain(&problem.text)));
            let why = problem.why.as_deref().unwrap_or_default();
            out.push(format!("  why: {}", plain(why)));
            for idea in &problem.ideas {
                out.push(format!("  idea: {}", plain(&idea.text)));
            }
            if !one.why.is_empty() {
                out.push(format!("  AI: {}", plain(&one.why)));
            }
            for idea in &one.ideas {
                out.push(format!("  AI idea: {}", plain(idea)));
            }
        }
        if !answer.summary.is_empty() {
            out.push(format!("\nAI: {}", plain(&answer.summary)));
        }
        for idea in &answer.ideas {
            out.push(format!("AI idea for the app: {}", plain(idea)));
        }
        for (number, change) in answer.changes.iter().enumerate() {
            let title = plain(&change.title);
            match change.checked {
                true => out.push(format!("\nIt passed `vector2 check` in a copy: {title}. Nothing was changed.")),
                false => out.push(format!("\nChange {}: {title} (not checked)", number + 1)),
            }
            for edit in &change.edits {
                out.push(format!("  {}:{} becomes:\n{}", edit.file, edit.line, plain(&edit.new_text)));
            }
        }
        if answer.changes.iter().any(|change| !change.checked) {
            out.push("Read it first. `vector2 advise --check N` runs it in a copy and checks it.".into());
        }
        if looked && answer.problems.is_empty() && answer.changes.is_empty() && answer.summary.is_empty() && answer.error.is_none() {
            out.push("No problem found.".into());
        }
    }
    out.extend(answer.notes.iter().map(|note| plain(note)));
    if answer.status.configured {
        out.push(format!("Tokens of today: {} of {}.", answer.status.used, answer.status.limit));
    }
    out.join("\n")
}
