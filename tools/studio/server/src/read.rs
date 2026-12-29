//! Reads an answer of `vector2`: the last line of its output.

use serde::de::DeserializeOwned;
use v2_studio_format::{FORMAT, Head};

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// No line with `format`: this `vector2` does not have the word yet.
    TooOld,
    /// A newer format than this extension reads.
    Newer(u32),
    Broken(String),
}

impl Refused {
    /// The one text for the developer.
    pub fn text(&self, word: &str) -> String {
        match self {
            Self::TooOld => format!("this vector2 is too old for {word}. Update it in .venv"),
            Self::Newer(n) => format!(
                "vector2 answers in format {n}, this extension reads {FORMAT}. Update the extension"
            ),
            Self::Broken(why) => {
                format!("vector2 {word} gave an answer that cannot be read: {why}")
            }
        }
    }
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

    use super::{Refused, answer};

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
