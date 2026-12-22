use std::fmt;

use tokio_postgres::error::SqlState;

/// What can go wrong. No message holds the password or a value.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// All connections were in use for the whole waiting time.
    PoolTimeout,
    /// No connection could be made.
    Connect(String),
    /// The connection ended during a query. Nobody knows if it had an effect.
    Lost,
    /// A value does not suit its place. Nothing was sent.
    Param {
        /// Counted from 1, as in `$1`.
        place: usize,
        message: String,
    },
    /// The query ran longer than the limit and was stopped.
    Timeout,
    /// PostgreSQL refused the query.
    Refused {
        /// Five letters or digits, such as `23505`.
        code: String,
        message: String,
        constraint: Option<String>,
    },
    /// `sql` takes only statements that read or change rows.
    Statement,
    /// A result that cannot be read.
    Column { name: String, message: String },
    /// A statement for a transaction that has been committed or rolled back.
    Ended,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PoolTimeout => f.write_str("no database connection became free in time"),
            Self::Connect(why) => write!(f, "cannot connect to the database: {why}"),
            Self::Lost => f.write_str("the database connection was lost"),
            Self::Param { place, message } => write!(f, "parameter ${place}: {message}"),
            Self::Timeout => f.write_str("the query took too long"),
            Self::Refused { code, message, .. } => write!(f, "{message} ({code})"),
            Self::Statement => f.write_str(
                "only SELECT, INSERT, UPDATE, DELETE, MERGE, WITH, VALUES, TABLE, SHOW and EXPLAIN \
                 are possible here",
            ),
            Self::Column { name, message } => write!(f, "column {name}: {message}"),
            Self::Ended => f.write_str("the transaction has ended"),
        }
    }
}

impl std::error::Error for Error {}

impl From<tokio_postgres::Error> for Error {
    fn from(error: tokio_postgres::Error) -> Self {
        let Some(db) = error.as_db_error() else {
            return Self::Lost;
        };
        match *db.code() {
            SqlState::QUERY_CANCELED => Self::Timeout,
            // transaction_timeout and idle_in_transaction_session_timeout
            ref code if matches!(code.code(), "25P03" | "25P04") => Self::Timeout,
            SqlState::ADMIN_SHUTDOWN | SqlState::CRASH_SHUTDOWN => Self::Lost,
            // `detail()` is left out on purpose: it can hold values.
            ref code => Self::Refused {
                code: code.code().into(),
                // Messages about a wrong form repeat the value.
                message: if code.code().starts_with("22") {
                    "a value does not have the form that its type needs".into()
                } else {
                    db.message().into()
                },
                constraint: db.constraint().map(Into::into),
            },
        }
    }
}

/// What the caller of the API sees. The reason belongs in the log.
impl From<&Error> for v2_core::Error {
    fn from(error: &Error) -> Self {
        match error {
            Error::PoolTimeout => Self::PoolTimeout,
            Error::Connect(_) | Error::Lost => Self::DatabaseDown,
            Error::Timeout => Self::Deadline,
            Error::Param { .. }
            | Error::Refused { .. }
            | Error::Statement
            | Error::Column { .. }
            | Error::Ended => Self::Internal,
        }
    }
}
