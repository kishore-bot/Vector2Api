//! A plain connection for `v2-migrate`: it runs SQL text with text values and
//! gives every cell back as text. The migration itself opens its transaction.

use v2_db::datum::Datum;
use v2_db::driver::Rows;
use v2_migrate::Sql;

use crate::pool::Lease;

/// One leased connection, for the migration tool. Give it back with `end`.
pub struct PgSession {
    lease: Lease,
}

impl PgSession {
    pub(crate) fn new(lease: Lease) -> Self {
        Self { lease }
    }

    /// Gives the connection back, reset.
    pub async fn end(self) {
        self.lease.release().await;
    }
}

impl Sql for PgSession {
    async fn rows(&mut self, sql: &str, args: &[String]) -> Result<Vec<Vec<String>>, String> {
        let values: Vec<Datum> = args.iter().map(|a| Datum::Text(a.as_str().into())).collect();
        let answer = self
            .lease
            .conn()
            .run(sql, &values)
            .await
            .map_err(|fault| format!("{fault:?}"))?;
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
}
