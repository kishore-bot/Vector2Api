//! `long_transaction` of an entry: a transaction that stayed open longer than it
//! is written to the log, however it ends.

use std::time::{Duration, Instant};

use v2_sdk::{Host, Level};

/// Kept by a driver's transaction from its begin; says it when it is dropped.
pub struct LongTransaction {
    since: Instant,
    long: Duration,
    entry: std::sync::Arc<str>,
    host: Host,
}

impl LongTransaction {
    /// `entry` is the name of the database entry, `""` for `[db]`.
    #[must_use]
    pub fn begin(long: Duration, entry: std::sync::Arc<str>, host: Host) -> Self {
        Self { since: Instant::now(), long, entry, host }
    }
}

impl Drop for LongTransaction {
    fn drop(&mut self) {
        if let Some(text) = said(self.since.elapsed(), self.long, &self.entry) {
            self.host.log(Level::Warn, &text);
        }
    }
}

fn said(open: Duration, long: Duration, entry: &str) -> Option<String> {
    let name = if entry.is_empty() { "[db]".to_owned() } else { format!("[db.{entry}]") };
    (open > long).then(|| {
        format!(
            "a transaction of {name} was open for {:.1} s, longer than long_transaction = {} s",
            open.as_secs_f64(),
            long.as_secs_f64()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_transaction_past_the_limit_is_said() {
        let long = Duration::from_secs(1);
        assert_eq!(said(long, long, ""), None);
        assert_eq!(
            said(Duration::from_millis(1500), long, "shop").as_deref(),
            Some("a transaction of [db.shop] was open for 1.5 s, longer than long_transaction = 1 s")
        );
    }
}
