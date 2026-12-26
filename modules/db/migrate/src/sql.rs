//! What this crate needs from a driver: run SQL text, get text back. The driver
//! crate implements it later. This crate never names a driver.

use std::future::Future;

pub trait Sql: Send {
    /// Runs `sql` with `args` as `$1`, `$2`, ... and returns every row as text.
    /// A NULL comes back as an empty text: the statements here never return NULL.
    /// An `Err` is the database text, for the log only.
    fn rows(
        &mut self,
        sql: &str,
        args: &[String],
    ) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send;
}
