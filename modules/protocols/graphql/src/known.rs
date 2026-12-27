//! Known documents: the `*.graphql` files of a folder, found by the SHA-256 of
//! their bytes. They are read and parsed once, at the start.

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::lang::{self, Document, Refusal};
use crate::settings::Config;

/// The most known documents.
const MOST: usize = 1024;

pub(crate) type Known = HashMap<String, Arc<Document>>;

/// The SHA-256 of a document, in small hex letters.
pub(crate) fn hash(text: &str) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(text.as_bytes()) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn one(path: &Path, config: &Config) -> Result<(String, Document), String> {
    let name = path.display();
    let size = std::fs::metadata(path).map_err(|error| format!("cannot read {name}: {error}"))?.len();
    let long = || format!("{name} is longer than max_document = {}", config.max_document);
    if size > config.max_document as u64 {
        return Err(long());
    }
    let text = std::fs::read_to_string(path).map_err(|error| format!("cannot read {name}: {error}"))?;
    let document = lang::parse(&text, config.max_tokens).map_err(|refusal| match refusal {
        Refusal::Invalid(why) | Refusal::TooLarge(why) => format!("{name}: {why}"),
    })?;
    Ok((hash(&text), document))
}

/// The documents of the folder. Without a folder there are none.
pub(crate) fn load(folder: Option<&Path>, config: &Config) -> Result<Known, String> {
    let mut known = Known::new();
    let Some(folder) = folder else { return Ok(known) };
    let wrong = |error: std::io::Error| format!("cannot read the documents folder {}: {error}", folder.display());
    for entry in std::fs::read_dir(folder).map_err(wrong)? {
        let path = entry.map_err(wrong)?.path();
        if path.extension().is_none_or(|kind| kind != "graphql") {
            continue;
        }
        if known.len() >= MOST {
            return Err(format!("the documents folder has more than {MOST} documents"));
        }
        let (hash, document) = one(&path, config)?;
        known.insert(hash, Arc::new(document));
    }
    Ok(known)
}
