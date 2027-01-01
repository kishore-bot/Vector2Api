//! What an erase reports: every table with its counts, and what it could not
//! reach. No value of the person is in it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use v2_userdata_contract::{Part, Removed};

#[expect(clippy::trivially_copy_pass_by_ref, reason = "the form that serde asks for")]
fn none(count: &i64) -> bool {
    *count == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Table {
    /// Rows of the plan that was confirmed.
    pub(crate) planned: i64,
    /// Rows that the run saw removed. A crash between a delete and its record can
    /// leave this below the truth; the last walk says that nothing is left.
    pub(crate) removed: i64,
    /// Rows that an export gave out. A block that is asked twice counts twice.
    #[serde(default, skip_serializing_if = "none")]
    pub(crate) given: i64,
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

    pub(crate) fn give(&mut self, parts: &[Part]) {
        // As in a plan: one line says "kept" only when all its rows stay.
        for part in parts {
            let new = || Table { kept: part.kept.clone(), ..Table::default() };
            let table = self.tables.entry(part.table.clone()).or_insert_with(new);
            table.given += i64::try_from(part.rows.len()).unwrap_or(i64::MAX);
            if part.kept.is_empty() {
                table.kept.clear();
            }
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
