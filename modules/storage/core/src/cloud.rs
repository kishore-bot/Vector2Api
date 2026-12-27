//! What the cloud providers share: object names under the bucket prefix, and the
//! listing rules that match local disk (hidden names skipped, a limit for each listing).

use v2_sdk::Error;

use crate::error::{failed, invalid};
use crate::path::Key;

/// The part size of a cloud upload, in bytes.
pub use crate::limits::PART;

/// Rows asked for in one page of a listing.
pub const PAGE: &str = "1000";
/// Pages of one listing at most. A provider that gives empty pages for ever ends here.
const MAX_PAGES: usize = 1000;

/// The object name of a key: the bucket prefix, the tenant folder and the names, joined with `/`.
pub fn object_name(prefix: &str, key: &Key) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !prefix.is_empty() {
        parts.push(prefix);
    }
    parts.extend(key.levels());
    parts.join("/")
}

/// The keys of a listing, page by page. Only names below the folder count; hidden
/// names and empty parts are skipped, as on local disk. More than `limit` is refused,
/// so a listing is never cut short without saying so.
pub struct Listing<'a> {
    base: &'a str,
    folder: &'a Key,
    limit: usize,
    found: Vec<(Key, u64)>,
    rows: usize,
    pages: usize,
}

impl<'a> Listing<'a> {
    /// `base` is the object name of `folder` and a `/`.
    pub fn new(base: &'a str, folder: &'a Key, limit: usize) -> Self {
        Self { base, folder, limit, found: Vec::new(), rows: 0, pages: 0 }
    }

    /// Adds the object names of one page, each with its size.
    pub fn page<'n>(&mut self, names: impl Iterator<Item = (&'n str, u64)>) -> Result<(), Error> {
        self.pages += 1;
        if self.pages > MAX_PAGES {
            return Err(failed("the provider gave too many pages for one listing"));
        }
        for (name, size) in names {
            self.rows += 1;
            // Hidden objects count too, so that they cannot make a listing run for ever.
            if self.rows > self.limit.saturating_mul(4).saturating_add(1000) {
                return Err(invalid("a folder holds too many entries. List it in parts"));
            }
            let Some(rest) = name.strip_prefix(self.base) else {
                continue;
            };
            if rest.split('/').any(|part| part.is_empty() || part.starts_with('.')) {
                continue;
            }
            if self.found.len() >= self.limit {
                return Err(invalid(format!("a folder holds more than {} files. List it in parts", self.limit)));
            }
            let mut below: Vec<String> = self.folder.names().to_vec();
            below.extend(rest.split('/').map(str::to_owned));
            if let Some(key) = Key::listed(self.folder.tenant_folder(), below) {
                self.found.push((key, size));
            }
        }
        Ok(())
    }

    pub fn done(self) -> Vec<(Key, u64)> {
        self.found
    }
}
