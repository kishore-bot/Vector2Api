//! The connection of the command: SQL text in, every cell as text out.

use std::time::Duration;

use mysql_async::Value;
use v2_migrate::Sql;

use crate::conn::Conn;

pub(super) struct CommandSql {
    conn: Conn,
}

impl CommandSql {
    pub(super) fn new(conn: Conn) -> Self {
        Self { conn }
    }

    pub(super) async fn close(self) {
        self.conn.close().await;
    }
}

fn text(value: Option<&Value>) -> Result<String, String> {
    Ok(match value {
        None | Some(Value::NULL) => String::new(),
        Some(Value::Bytes(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        Some(Value::Int(number)) => number.to_string(),
        Some(Value::UInt(number)) => number.to_string(),
        Some(Value::Float(number)) => number.to_string(),
        Some(Value::Double(number)) => number.to_string(),
        Some(_) => return Err("the migration reads only text and numbers".into()),
    })
}

impl Sql for CommandSql {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let values = args.iter().map(|arg| Value::Bytes(arg.as_bytes().to_vec())).collect();
        // A lock that was not given in time reads `Contended(...)`.
        let answer = self.conn.exec(sql, values).await.map_err(|fault| format!("{fault:?}"))?;
        answer
            .rows
            .iter()
            .map(|row| (0..row.len()).map(|column| text(row.as_ref(column))).collect())
            .collect()
    }

    async fn pause(&mut self, time: Duration) {
        tokio::time::sleep(time).await;
    }
}
