//! One statement of a plan, with the risk that a reviewer must see.

use std::fmt;

use crate::advice;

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

/// An index on a table that exists. It is built outside the transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnIndex {
    pub table: String,
    pub name: String,
}

/// How a step breaks the old version of the app while both versions run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Breaks {
    DropTable(String),
    DropColumn { table: String, column: String },
    RenameTable { old: String, new: String },
    RenameColumn { table: String, old: String, new: String },
    /// A column that must now have a value and has no default.
    Required { table: String, column: String },
    NewType { table: String, column: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub sql: String,
    pub risk: Risk,
    pub reason: String,
    pub loss: Option<Loss>,
    pub alone: Option<OwnIndex>,
    pub breaks: Option<Breaks>,
    /// The table that SQLite makes new, on the step that drops the old one: what
    /// hangs on it is made again.
    pub rebuild: Option<String>,
}

impl Step {
    #[must_use]
    pub fn new(sql: String, risk: Risk, reason: &str) -> Self {
        Self { sql, risk, reason: reason.to_owned(), loss: None, alone: None, breaks: None, rebuild: None }
    }

    #[must_use]
    pub fn lossy(mut self, loss: Loss) -> Self {
        self.loss = Some(loss);
        self
    }

    #[must_use]
    pub fn alone(mut self, index: OwnIndex) -> Self {
        self.alone = Some(index);
        self
    }

    #[must_use]
    pub fn breaking(mut self, breaks: Breaks) -> Self {
        self.breaks = Some(breaks);
        self
    }

    /// The statement as it runs inside a transaction, where `CONCURRENTLY` cannot.
    #[must_use]
    pub fn plain_sql(&self) -> String {
        self.sql.replacen("CREATE INDEX CONCURRENTLY ", "CREATE INDEX ", 1)
    }
}

/// The steps as the reviewer reads them: risk, reason, the statement, then what to
/// do first when the step is not safe for a deploy.
#[must_use]
pub fn describe(steps: &[Step]) -> String {
    steps
        .iter()
        .map(|step| {
            let mut text = format!("[{}] {}\n  {}", step.risk, step.reason, step.sql);
            for note in advice::notes(step) {
                text.push_str("\n  ");
                text.push_str(&note);
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}
