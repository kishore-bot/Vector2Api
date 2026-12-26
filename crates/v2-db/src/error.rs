use std::fmt;

use tokio_postgres::error::SqlState;
use v2_core::Response;
use v2_core::error::{Error as Refusal, refusal};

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
    /// A text that PostgreSQL cannot store, such as one with a zero byte. The
    /// client sends such text, so it is a bad request, not a fault here.
    Unstorable { place: usize, message: String },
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
            Self::Param { place, message } | Self::Unstorable { place, message } => {
                write!(f, "parameter ${place}: {message}")
            }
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

/// Python's text for 55P03 (`lock_not_available`), from `_failure` in `vector2/data/database/errors.py`.
pub const LOCKED: &str = "another request holds a lock on this data, try again";
/// Python's text for a deadlock or a serialization failure that stays after the retries.
pub const CONTENDED: &str = "another request changed the same data at the same time, try again";

impl Error {
    /// A deadlock or a serialization failure: the transaction may run again.
    pub fn is_contended(&self) -> bool {
        matches!(self, Self::Refused { code, .. } if code == "40001" || code == "40P01")
    }

    fn sqlstate(&self) -> Option<&str> {
        match self {
            Self::Refused { code, .. } => Some(code),
            _ => None,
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
            Error::Refused { code, .. } if matches!(&**code, "55P03" | "40001" | "40P01") => {
                Self::Conflict
            }
            Error::Unstorable { .. } => Self::BadRequest,
            Error::Param { .. }
            | Error::Refused { .. }
            | Error::Statement
            | Error::Column { .. }
            | Error::Ended => Self::Internal,
        }
    }
}

/// The answer of the Python host to the same error: a locked row or a
/// conflict between transactions is a 409 with Python's text, the rest is
/// what `v2_core::Error` says. Only a 500 needs a line in the log.
pub fn answer(error: &Error) -> Response {
    match error.sqlstate() {
        Some("55P03") => refusal(Refusal::Conflict, LOCKED),
        Some("40001" | "40P01") => refusal(Refusal::Conflict, CONTENDED),
        _ => Refusal::from(error).into(),
    }
}

/// What a broken rule of one table means for the client, as `_explained`
/// in `vector2/data/database/errors.py` says it. Python writes the list once, at startup.
#[derive(Debug, Clone, Default)]
pub struct Explain {
    rules: Vec<Rule>,
    /// The answer to a duplicate whose rule is not in the list.
    taken: Box<str>,
}

#[derive(Debug, Clone)]
struct Rule {
    constraint: Box<str>,
    /// A unique rule (409) counts only for 23505. A reference or a check
    /// (400) counts for any refusal that names it, as in Python.
    unique: bool,
    message: Box<str>,
}

impl Explain {
    /// `rules` are `(constraint, status, message)` with status 409 or 400.
    ///
    /// # Errors
    /// Another status.
    pub fn new(rules: Vec<(String, u16, String)>, taken: String) -> Result<Self, String> {
        let rules = rules
            .into_iter()
            .map(|(constraint, status, message)| {
                let unique = match status {
                    409 => true,
                    400 => false,
                    other => return Err(format!("a rule answers 409 or 400, not {other}")),
                };
                Ok(Rule {
                    constraint: constraint.into(),
                    unique,
                    message: message.into(),
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            rules,
            taken: taken.into(),
        })
    }

    /// The answer for the client, or None when Python would not explain it
    /// either: then it is a 500, and the reason goes to the log.
    pub fn explain(&self, error: &Error) -> Option<Response> {
        let Error::Refused {
            code, constraint, ..
        } = error
        else {
            return None;
        };
        let unique = code == "23505";
        let found = constraint.as_deref().and_then(|name| {
            self.rules
                .iter()
                .find(|rule| rule.unique == unique && *rule.constraint == *name)
        });
        match found {
            Some(rule) if rule.unique => Some(refusal(Refusal::Conflict, &rule.message)),
            Some(rule) => Some(refusal(Refusal::BadRequest, &rule.message)),
            None if unique => Some(refusal(Refusal::Conflict, &self.taken)),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(code: &str, constraint: Option<&str>) -> Error {
        Error::Refused {
            code: code.into(),
            message: "no".into(),
            constraint: constraint.map(Into::into),
        }
    }

    fn body(response: &Response) -> (u16, String) {
        (
            response.status.as_u16(),
            String::from_utf8(response.body.to_vec()).unwrap(),
        )
    }

    #[test]
    fn locks_and_conflicts_are_409_with_the_text_of_python() {
        assert_eq!(
            body(&answer(&refused("55P03", None))),
            (
                409,
                format!(r#"{{"error":{{"code":"E_CONFLICT","message":"{LOCKED}"}}}}"#)
            )
        );
        for code in ["40001", "40P01"] {
            assert!(refused(code, None).is_contended());
            assert_eq!(body(&answer(&refused(code, None))).0, 409);
        }
        assert!(!refused("23505", None).is_contended());
        assert_eq!(body(&answer(&refused("23505", Some("x")))).0, 500);
        assert_eq!(body(&answer(&Error::Timeout)).0, 504);
        assert_eq!(body(&answer(&Error::Lost)).0, 503);
    }

    #[test]
    fn rules_of_the_table() {
        let explain = Explain::new(
            vec![
                (
                    "orders_number_key".into(),
                    409,
                    "this number is already taken".into(),
                ),
                (
                    "orders_customer_fkey".into(),
                    400,
                    "customer: there is no such Customer".into(),
                ),
                (
                    "orders_qty_check".into(),
                    400,
                    "qty: the value is not allowed".into(),
                ),
            ],
            "this Order exists already".into(),
        )
        .unwrap();
        let said = |error: Error| explain.explain(&error).as_ref().map(body);
        assert_eq!(
            said(refused("23505", Some("orders_number_key"))),
            Some((
                409,
                r#"{"error":{"code":"E_CONFLICT","message":"this number is already taken"}}"#
                    .into()
            ))
        );
        assert_eq!(
            said(refused("23505", Some("orders_pkey"))).unwrap().1,
            r#"{"error":{"code":"E_CONFLICT","message":"this Order exists already"}}"#
        );
        assert_eq!(
            said(refused("23503", Some("orders_customer_fkey"))),
            Some((
                400,
                r#"{"error":{"code":"E_VALIDATION","message":"customer: there is no such Customer"}}"#
                    .into()
            ))
        );
        assert_eq!(
            said(refused("23514", Some("orders_qty_check"))).unwrap().0,
            400
        );
        // A unique rule says nothing about another refusal, as in Python.
        assert_eq!(said(refused("23514", Some("orders_number_key"))), None);
        assert_eq!(said(refused("23503", Some("other_fkey"))), None);
        assert_eq!(said(Error::Lost), None);
        assert!(Explain::new(vec![("x".into(), 404, "y".into())], String::new()).is_err());
    }
}
