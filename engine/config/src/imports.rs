//! `[imports]`: the libraries that are loaded at their first use.

use v2_core::StartupError;
use v2_schema::Type;

use crate::file::Config;
use crate::settings::{TEXT, optional};

impl Config {
    /// `[imports] lazy`: names of modules, such as `pandas` or `google.cloud.storage`.
    /// Whether they exist is seen where Python is.
    ///
    /// # Errors
    /// It is no list of texts, or a key is unknown.
    pub fn lazy_imports(&mut self) -> Result<Vec<String>, StartupError> {
        let names = Type::List { item: Box::new(TEXT), min_len: 0, max_len: 256, unique: false };
        let mut values = self.fields("imports", "Imports", vec![optional("lazy", names, "[]")])?;
        Ok(values.texts().unwrap_or_default())
    }
}
