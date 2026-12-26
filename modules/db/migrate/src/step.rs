//! One statement of a plan, with the risk that a reviewer must see.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Cannot lose data and cannot block a busy table for long.
    Safe,
    /// Works, but a person must read it: it may block writes or backfill.
    Review,
    /// Can delete stored data or change its type.
    Destructive,
}

impl fmt::Display for Risk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Safe => "safe",
            Self::Review => "review",
            Self::Destructive => "destructive",
        })
    }
}

/// What a destructive step can lose. A rollback checks it before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loss {
    Table(String),
    Column { table: String, column: String },
    Type { table: String, column: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub sql: String,
    pub risk: Risk,
    pub reason: String,
    pub loss: Option<Loss>,
}

impl Step {
    #[must_use]
    pub fn new(sql: String, risk: Risk, reason: &str) -> Self {
        Self { sql, risk, reason: reason.to_owned(), loss: None }
    }

    #[must_use]
    pub fn lossy(mut self, loss: Loss) -> Self {
        self.loss = Some(loss);
        self
    }
}

/// The steps as the reviewer reads them: risk, reason, then the statement.
#[must_use]
pub fn describe(steps: &[Step]) -> String {
    steps
        .iter()
        .map(|step| format!("[{}] {}\n  {}", step.risk, step.reason, step.sql))
        .collect::<Vec<_>>()
        .join("\n")
}
