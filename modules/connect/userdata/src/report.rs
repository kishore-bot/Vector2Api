//! What an erase reports: every table with its counts, and what it could not
//! reach. No value of the person is in it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use v2_userdata_contract::Removed;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Table {
    /// Rows of the plan that was confirmed.
    pub(crate) planned: i64,
    /// Rows that the run saw removed. A crash between a delete and its record can
    /// leave this below the truth; the last walk says that nothing is left.
    pub(crate) removed: i64,
    /// "" for rows that are removed, else why they stay.
    pub(crate) kept: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Report {
    pub(crate) tables: BTreeMap<String, Table>,
    pub(crate) notes: Vec<String>,
}

impl Report {
    pub(crate) fn add(&mut self, removed: &[Removed]) {
        for one in removed {
            self.tables.entry(one.table.clone()).or_default().removed += one.count;
        }
    }

    pub(crate) fn text(&self) -> String {
        // Only texts and numbers: this cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    pub(crate) fn read(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }
}
