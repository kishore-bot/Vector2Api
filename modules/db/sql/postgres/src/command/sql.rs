//! The connection of the command: SQL text in, every cell as text out.

use std::time::Duration;

use v2_db::datum::Datum;
use v2_db::driver::Rows;
use v2_migrate::Sql;

use crate::conn::Conn;

/// A plain connection. The migration opens its own transactions.
pub struct CommandSql {
    conn: Conn,
}

impl CommandSql {
    pub(super) fn new(conn: Conn) -> Self {
        Self { conn }
    }

    pub(super) async fn stop(self) {
        self.conn.stop().await;
    }
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let values: Vec<Datum> = args.iter().map(|a| Datum::Text(a.as_str().into())).collect();
        let answer = self.conn.run(sql, &values).await.map_err(|fault| format!("{fault:?}"))?;
        let mut out = Vec::with_capacity(answer.len());
        for row in 0..answer.len() {
            let mut cells = Vec::with_capacity(answer.width());
            for column in 0..answer.width() {
                let text = match answer.get(row, column).map_err(|f| format!("{f:?}"))? {
                    Datum::Null => String::new(),
                    Datum::Bool(flag) => flag.to_string(),
                    Datum::Int(n) => n.to_string(),
                    Datum::Float(x) => x.to_string(),
                    Datum::Text(text) => text.to_string(),
                    Datum::Time(_) | Datum::Duration(_) | Datum::Bytes(_) | Datum::List(_) => {
                        return Err("the migration reads only text, numbers and bools".into());
                    }
                };
                cells.push(text);
            }
            out.push(cells);
        }
        Ok(out)
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}
