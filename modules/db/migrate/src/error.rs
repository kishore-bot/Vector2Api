//! Errors of the migration crate. Each text says what to change. Database text
//! is kept for the log: `Database` does not print it.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A model cannot become a table this crate can migrate. The text names it.
    Model(String),
    /// A change that cannot be planned safely. The text names the table.
    Plan(String),
    /// Steps need a yes. `token` confirms exactly these steps.
    Approval { token: String, review: String },
    /// The approval is for another plan. Inspect the plan again.
    Stale,
    /// The live schema differs from the recorded one. The text lists the differences.
    Drift(String),
    /// A revision file or the applied history is wrong or was changed.
    History(String),
    /// Another migration holds the advisory lock, also after the wait.
    Busy,
    /// A table stayed locked by others through every try.
    Locked,
    /// The lock of this run is gone: nothing more is written.
    LockLost,
    /// A rollback would lose data or cannot be reversed.
    Rollback(String),
    /// The database failed. The detail is for the log.
    Database(String),
    /// The migration folder cannot be read or written.
    Io(String),
    /// The words of the command are wrong. The text says what to write.
    Usage(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(text) | Self::Plan(text) | Self::Drift(text) | Self::History(text)
            | Self::Rollback(text) => f.write_str(text),
            Self::Approval { token, review } => write!(
                f,
                "{review}\nReview the steps, then confirm with approval {token}"
            ),
            Self::Stale => f.write_str(
                "stale approval: the steps changed since they were reviewed, inspect them again",
            ),
            Self::Busy => f.write_str(
                "another migration still runs: run it again when that one ends, or raise migrate_wait in [db]",
            ),
            Self::Locked => f.write_str(
                "a table stayed locked by other transactions, so nothing of this revision was kept: \
                 end the long transaction, or raise migrate_lock_timeout in [db], then run it again",
            ),
            Self::LockLost => f.write_str(
                "the migration lock of this run is gone: its time ran out or somebody removed it. Nothing more \
                 was written, also not the history. Run vector2 migrate again: it goes on from what the database has",
            ),
            Self::Database(_) => {
                f.write_str(
                    "database statement failed, see the log for the detail. Revisions applied before \
                     it stay: vector2 db status shows them",
                )
            }
            Self::Io(text) => write!(f, "cannot access migrations: {text}, check the project folder"),
            Self::Usage(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}
