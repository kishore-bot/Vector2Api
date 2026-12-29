//! How an upload lies in storage. Nothing but the names of its files says where it
//! stands, so one listing tells everything:
//!
//! ```text
//! _uploads/USER/ID/i<expires>.<length>   the `Upload-Metadata` of the client
//! _uploads/USER/ID/p<offset>.<length>    one part
//! _uploads/USER/ID/done                  the parts became one file
//! uploads/ID.EXT                         that file, which now belongs to the app
//! ```
//!
//! Parts with the same offset hold bytes of the same file, so any of them is good,
//! and two requests at once cannot make a wrong file.

use std::collections::{BTreeMap, HashMap};

use sha2::{Digest, Sha256};

/// The most parts of one upload, so a listing stays small.
pub(crate) const MOST_PARTS: usize = 1100;

pub(crate) fn user_folder(user: &str) -> String {
    let hash = Sha256::digest(user.as_bytes());
    let mut name = String::from("_uploads/");
    for byte in &hash[..16] {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// The number of an upload: 32 hex digits.
pub(crate) fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What the files of one upload say.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    /// `(expires, length)` of the info file.
    pub info: Option<(u64, u64)>,
    /// The longest part at each offset.
    pub parts: BTreeMap<u64, u64>,
    /// Every file, as a path of storage.
    pub files: Vec<String>,
    pub done: bool,
}

impl Found {
    pub(crate) fn take(&mut self, path: &str, name: &str) {
        self.files.push(path.to_owned());
        let pair = |text: &str| -> Option<(u64, u64)> {
            let (first, second) = text.split_once('.')?;
            Some((first.parse().ok()?, second.parse().ok()?))
        };
        if name == "done" {
            self.done = true;
        } else if let Some(info) = name.strip_prefix('i').and_then(pair) {
            self.info = Some(info);
        } else if let Some((offset, length)) = name.strip_prefix('p').and_then(pair)
            && length > 0
        {
            let longest = self.parts.entry(offset).or_default();
            *longest = (*longest).max(length);
        }
    }

    /// The parts from the start without a gap: `(offset, length)`.
    pub(crate) fn chain(&self) -> Vec<(u64, u64)> {
        let mut chain = Vec::new();
        let mut at = 0u64;
        while let Some(&length) = self.parts.get(&at) {
            chain.push((at, length));
            at = at.saturating_add(length);
        }
        chain
    }

    /// The bytes that are there.
    pub(crate) fn offset(&self) -> u64 {
        match self.info {
            Some((_, length)) if self.done => length,
            _ => self.chain().last().map_or(0, |(at, length)| at + length),
        }
    }

    /// The paths to delete, the info file last: an upload that is half removed
    /// is still found by the next clean-up.
    pub(crate) fn removal(&self) -> Vec<String> {
        let mut files = self.files.clone();
        files.sort_by_key(|path| path.rsplit('/').next().is_some_and(|name| name.starts_with('i')));
        files
    }
}

/// Sorts a listing of a user folder into its uploads.
pub(crate) fn uploads(folder: &str, listed: &[String]) -> HashMap<String, Found> {
    let mut found: HashMap<String, Found> = HashMap::new();
    for path in listed {
        let rest = path.strip_prefix(folder).and_then(|rest| rest.strip_prefix('/'));
        if let Some((id, name)) = rest.and_then(|rest| rest.split_once('/'))
            && id_ok(id)
        {
            found.entry(id.to_owned()).or_default().take(path, name);
        }
    }
    found
}
