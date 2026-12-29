//! The answer of the model, taken only when it has exactly the asked form.

use serde::{Deserialize, Serialize};

const MOST_ANSWER: usize = 64 * 1024;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Answer {
    pub summary: String,
    pub problems: Vec<Said>,
    pub ideas: Vec<String>,
    /// Vector2 AI sees no files, so it proposes none.
    #[serde(default)]
    pub changes: Vec<Proposed>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Said {
    pub n: usize,
    pub why: String,
    pub ideas: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposed {
    #[serde(default)]
    pub n: usize,
    pub title: String,
    pub edits: Vec<Replace>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replace {
    pub file: String,
    pub find: String,
    pub replace: String,
}

/// A text for a terminal or a page: no control characters, and not endless.
fn plain(text: &mut String) {
    let kept = text.chars().filter(|c| *c == '\n' || !(c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')));
    *text = kept.take(2_000).collect();
}

/// The JSON of an answer: bare, or in one fenced block, after the thoughts of a
/// model that writes them as `<think>`.
fn body(text: &str) -> &str {
    let mut text = text.trim();
    if let Some(rest) = text.strip_prefix("<think>")
        && let Some((_, after)) = rest.split_once("</think>")
    {
        text = after.trim();
    }
    let fenced = text.strip_prefix("```").and_then(|rest| rest.strip_suffix("```"));
    match fenced {
        Some(inner) => inner.strip_prefix("json").unwrap_or(inner).trim(),
        None => text,
    }
}

/// `problems`: how many were asked about.
pub(crate) fn read(text: &str, problems: usize) -> Result<Answer, String> {
    let bad = |why: &str| format!("the answer of the model has not the asked form ({why}). Ask again, or use another model");
    if text.len() > MOST_ANSWER {
        return Err(bad("too long"));
    }
    let mut answer: Answer = serde_json::from_str(body(text)).map_err(|_| bad("not the JSON that was asked for"))?;
    let known = |n: usize| (1..=problems).contains(&n);
    if !answer.problems.iter().all(|one| known(one.n)) {
        return Err(bad("it names a problem that was not sent"));
    }
    if answer.problems.len() > problems || answer.ideas.len() > 12 || answer.changes.len() > 3 {
        return Err(bad("too many entries"));
    }
    // A change for no problem at all is one for the app as a whole.
    answer.changes.retain(|one| (one.n == 0 || known(one.n)) && (1..=8).contains(&one.edits.len()));
    plain(&mut answer.summary);
    answer.ideas.iter_mut().for_each(plain);
    for one in &mut answer.problems {
        one.ideas.truncate(5);
        plain(&mut one.why);
        one.ideas.iter_mut().for_each(plain);
    }
    answer.changes.iter_mut().for_each(|one| plain(&mut one.title));
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::read;

    const GOOD: &str = r#"{"summary":"s","problems":[{"n":1,"why":"w","ideas":["i"]}],"ideas":[],"changes":[]}"#;

    #[test]
    fn bare_fenced_and_after_thoughts() {
        for text in [GOOD.to_owned(), format!("```json\n{GOOD}\n```"), format!("<think>hm</think>\n{GOOD}")] {
            assert_eq!(read(&text, 1).unwrap().summary, "s");
        }
    }

    #[test]
    fn anything_else_is_an_error_and_not_a_guess() {
        for wrong in ["", "Sure! Here it is", "{}", &GOOD.replace("\"ideas\":[]", "\"ideas\":[],\"run\":1")] {
            assert!(read(wrong, 1).is_err(), "{wrong}");
        }
        assert!(read(GOOD, 0).is_err(), "a problem that was not sent");
    }
}
