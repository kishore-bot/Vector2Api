//! What a put does, decided from what is stored, before anything is paid.

use v2_sdk::Error;

use crate::errors::superseded;

/// The row of a document, as `STORED` reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stored {
    pub(crate) source: String,
    pub(crate) version: i64,
    pub(crate) digest: String,
    pub(crate) removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    /// This version with this content is stored.
    Nothing,
    /// The same content in a higher version: only the version and date change.
    Touch,
    /// New content: embed, then replace.
    Write,
}

pub(crate) fn decide(stored: Option<&Stored>, source: &str, version: i64, digest: &str) -> Result<Plan, Error> {
    let Some(stored) = stored else { return Ok(Plan::Write) };
    let older = || superseded("Use the document's existing RAG source and a newer version.");
    if stored.source != source {
        return Err(older());
    }
    let same = !stored.removed && stored.digest == digest;
    match version.cmp(&stored.version) {
        std::cmp::Ordering::Less => Err(older()),
        std::cmp::Ordering::Equal if same => Ok(Plan::Nothing),
        std::cmp::Ordering::Equal => Err(older()),
        std::cmp::Ordering::Greater if same => Ok(Plan::Touch),
        std::cmp::Ordering::Greater => Ok(Plan::Write),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(version: i64, digest: &str, removed: bool) -> Stored {
        Stored { source: "manuals".into(), version, digest: digest.into(), removed }
    }

    #[test]
    fn a_new_document_is_written() {
        assert_eq!(decide(None, "manuals", 1, "a").unwrap(), Plan::Write);
    }

    #[test]
    fn an_old_version_never_wins() {
        assert!(decide(Some(&stored(5, "a", false)), "manuals", 4, "a").is_err());
        assert!(decide(Some(&stored(5, "a", false)), "manuals", 4, "b").is_err());
        // Also not after a removal.
        assert!(decide(Some(&stored(5, "", true)), "manuals", 5, "a").is_err());
        assert_eq!(decide(Some(&stored(5, "", true)), "manuals", 6, "a").unwrap(), Plan::Write);
    }

    #[test]
    fn the_same_content_is_not_embedded_again() {
        assert_eq!(decide(Some(&stored(5, "a", false)), "manuals", 5, "a").unwrap(), Plan::Nothing);
        assert_eq!(decide(Some(&stored(5, "a", false)), "manuals", 6, "a").unwrap(), Plan::Touch);
        assert!(decide(Some(&stored(5, "a", false)), "manuals", 5, "b").is_err());
    }

    #[test]
    fn another_source_is_refused() {
        assert!(decide(Some(&stored(5, "a", false)), "rules", 6, "a").is_err());
    }
}
