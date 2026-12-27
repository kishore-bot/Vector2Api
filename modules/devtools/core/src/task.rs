//! The task a person gave an agent: its goal and the files it may change.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::state;

pub const FILE: &str = "task.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub name: String,
    /// Files or folders, from the top of the repository.
    pub allow: Vec<String>,
    /// The commit at the start, so that commits of the agent stay visible.
    pub base: String,
}

impl Task {
    /// `features/order` allows `features/order/unit.py`, not `features/orders`.
    pub fn allows(&self, path: &str) -> bool {
        self.allow.iter().any(|one| {
            path.strip_prefix(one.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }
}

/// A name of a file or folder inside the project, without `.` and `..`.
pub fn clean(path: &str) -> Option<String> {
    let path = path.strip_prefix("./").unwrap_or(path).trim_end_matches('/');
    let fine = !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && !path.contains('\\')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    fine.then(|| path.to_owned())
}

/// The running task. A file that is there and cannot be trusted is an error.
pub fn current(folder: &Path) -> io::Result<Option<Task>> {
    let Some(bytes) = state::read(folder, FILE)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|_| {
        io::Error::other("the task file is damaged. A person ends it with: vector2 task end")
    })
}
