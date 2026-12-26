//! The connection of the command: SQL text in, every cell as text out. It is the
//! writer, so the transaction of a migration stays on it.

use std::time::Duration;

use rusqlite::params_from_iter;
use rusqlite::types::ValueRef;
use v2_migrate::Sql;

use crate::fault;
use crate::worker::Worker;

pub(super) struct CommandSql {
    worker: Worker,
}

impl CommandSql {
    pub(super) fn new(worker: Worker) -> Self {
        Self { worker }
    }
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let (sql, args) = (sql.to_owned(), args.to_vec());
        let answer = self
            .worker
            .call(move |conn| {
                let mut statement = conn.db.prepare(&sql)?;
                let width = statement.column_count();
                let mut rows = statement.query(params_from_iter(args))?;
                let mut out = Vec::new();
                while let Some(row) = rows.next()? {
                    let mut cells = Vec::with_capacity(width);
                    for column in 0..width {
                        cells.push(match row.get_ref(column)? {
                            ValueRef::Null => String::new(),
                            ValueRef::Integer(number) => number.to_string(),
                            ValueRef::Real(number) => number.to_string(),
                            ValueRef::Text(text) | ValueRef::Blob(text) => String::from_utf8_lossy(text).into_owned(),
                        });
                    }
                    out.push(cells);
                }
                Ok::<_, rusqlite::Error>(out)
            })
            .await;
        match answer {
            Ok(Ok(rows)) => Ok(rows),
            // A busy database reads `Contended(...)`, which the migration knows.
            Ok(Err(error)) => Err(format!("{:?}", fault::plain(&error))),
            Err(fault) => Err(format!("{fault:?}")),
        }
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}
