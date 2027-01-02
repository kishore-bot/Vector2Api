//! Reads an answer of `vector2`: the last line of its output.

use serde::de::DeserializeOwned;
use v2_studio_format::{FORMAT, Head};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// No line with `format`: this `vector2` does not have the word yet.
    TooOld,
    /// A newer format than this extension reads.
    Newer(u32),
    Broken(String),
    /// It ran and ended without an answer.
    Failed(String),
}

impl Refused {
    /// The one text for the developer.
    pub fn text(&self, word: &str) -> String {
        match self {
            Self::TooOld => format!("this vector2 is too old for {word}. Update it in .venv"),
            Self::Newer(n) => format!(
                "vector2 answers in format {n}, this extension reads {FORMAT}. Update the extension"
            ),
            Self::Failed(why) => format!("vector2 {word} failed: {why}"),
            Self::Broken(why) => {
                format!("vector2 {word} gave an answer that cannot be read: {why}")
            }
        }
    }
}

/// Why `vector2` gave no answer: it does not know the word, or it failed.
pub fn no_answer(errors: &str, out: &str, code: Option<i32>) -> Refused {
    const UNKNOWN: [&str; 6] = [
        "unknown command",
        "unknown option",
        "unrecognized arguments",
        "invalid choice",
        "unrecognized subcommand",
        "unexpected argument",
    ];
    let last = |text: &str| {
        let line = text.lines().rev().map(str::trim).find(|line| !line.is_empty());
        line.map(str::to_owned)
    };
    let said = |text: &str| last(text).is_some_and(|line| UNKNOWN.iter().any(|one| line.contains(one)));
    if said(errors) || said(out) {
        return Refused::TooOld;
    }
    // An exception and a panic end on standard error.
    // This file is also part of pulse, so it takes nothing of the server.
    let plain = |line: String| line.chars().filter(|c| !c.is_control()).take(300).collect::<String>();
    let why = last(errors).map(plain).map(|line| match code {
        Some(code) if code != 0 => format!("{line} (code {code})"),
        _ => line,
    });
    Refused::Failed(why.unwrap_or_else(|| "no answer".into()))
}

pub fn answer<T: DeserializeOwned>(output: &str) -> Result<T, Refused> {
    let line = output.lines().rev().find(|line| !line.trim().is_empty());
    let line = line.ok_or(Refused::TooOld)?.trim();
    let head: Head = serde_json::from_str(line).map_err(|_| Refused::TooOld)?;
    if head.format > FORMAT {
        return Err(Refused::Newer(head.format));
    }
    serde_json::from_str(line).map_err(|error| Refused::Broken(error.to_string()))
}

#[cfg(test)]
mod tests {
    use v2_studio_format::Check;

    use super::{Refused, answer, no_answer};

    #[test]
    fn only_an_unknown_word_means_too_old() {
        for said in [
            "error: unknown command pulse. Run: vector2 --help",
            "unknown option --json for check. Run: vector2 --help",
            "vector2: error: unrecognized arguments: --json",
        ] {
            assert_eq!(no_answer(said, "", Some(2)), Refused::TooOld, "{said}");
            assert_eq!(no_answer("", said, Some(2)), Refused::TooOld, "{said}");
        }
        let crash = "Traceback (most recent call last):\n  File x\nRuntimeError: boom\n\n";
        let failed = no_answer(crash, "loading\n", Some(1));
        assert_eq!(failed, Refused::Failed("RuntimeError: boom (code 1)".into()));
        assert!(failed.text("check").starts_with("vector2 check failed: RuntimeError"));
        assert_eq!(no_answer("", "", Some(0)), Refused::Failed("no answer".into()));
        assert_eq!(no_answer("", "", None), Refused::Failed("no answer".into()));
    }

    #[test]
    fn printed_lines_before_the_answer_are_skipped() {
        let check: Check = answer("loading\n{\"format\":1}\n\n").expect("answer");
        assert!(check.problems.is_empty());
    }

    #[test]
    fn an_old_or_newer_vector2_is_said_so() {
        let old = answer::<Check>("error: unknown option --json for check");
        assert_eq!(old.err(), Some(Refused::TooOld));
        assert_eq!(answer::<Check>("").err(), Some(Refused::TooOld));
        let newer = answer::<Check>("{\"format\":2,\"problems\":7}");
        assert_eq!(newer.err(), Some(Refused::Newer(2)));
        assert!(
            Refused::Newer(2)
                .text("check")
                .contains("Update the extension")
        );
    }
}
