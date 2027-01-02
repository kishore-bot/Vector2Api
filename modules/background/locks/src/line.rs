//! The lines of this process, one for each lock that somebody takes now. Only the first
//! of a line asks the database: each question is a transaction on the same row, and many
//! of them at once would use up the connections of the whole app.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{MutexGuard, Notify};
use tokio::time::{Instant, timeout_at};

/// The most calls that stand in the lines of this process at once.
pub(crate) const MOST: usize = 3072;

#[derive(Default)]
struct Line {
    /// Held by the one that asks. tokio gives it on first come, first served.
    turn: tokio::sync::Mutex<()>,
    /// This process let the lock go: no need to wait for the next look.
    freed: Notify,
}

#[derive(Default)]
struct Table {
    lines: HashMap<String, Arc<Line>>,
    standing: usize,
}

#[derive(Default)]
pub(crate) struct Lines(Mutex<Table>);

/// A place in the line of one lock. Dropped: left, and the last one takes the line away.
pub(crate) struct Place<'a> {
    lines: &'a Lines,
    key: &'a str,
    line: Arc<Line>,
}

impl Lines {
    /// None: too many wait for locks already.
    pub(crate) fn stand<'a>(&'a self, key: &'a str) -> Option<Place<'a>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.standing >= MOST {
            return None;
        }
        all.standing += 1;
        let line = Arc::clone(all.lines.entry(key.to_owned()).or_default());
        Some(Place { lines: self, key, line })
    }

    /// Wakes the first of the line.
    pub(crate) fn freed(&self, key: &str) {
        let line = self.0.lock().unwrap_or_else(PoisonError::into_inner).lines.get(key).cloned();
        if let Some(line) = line {
            line.freed.notify_one();
        }
    }
}

impl Place<'_> {
    /// The turn to ask, at the latest at `until`. Without a wait only when nobody has it.
    pub(crate) async fn turn(&self, until: Option<Instant>) -> Option<MutexGuard<'_, ()>> {
        match until {
            None => self.line.turn.try_lock().ok(),
            Some(until) => timeout_at(until, self.line.turn.lock()).await.ok(),
        }
    }

    /// Until `at`, or until this process lets the lock go.
    pub(crate) async fn rest(&self, at: Instant) {
        let _ = timeout_at(at, self.line.freed.notified()).await;
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut all = self.lines.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.standing -= 1;
        // The one of the table and ours: nobody else stands here.
        if Arc::strong_count(&self.line) == 2 {
            all.lines.remove(self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Instant, Lines, MOST};
    use std::time::Duration;

    #[tokio::test]
    async fn one_asks_the_others_wait_and_an_empty_line_goes_away() {
        let lines = Lines::default();
        let stand = |key| lines.stand(key).expect("a place");
        let (first, second, other) = (stand("a"), stand("a"), stand("b"));
        let turn = first.turn(None).await.expect("nobody is there");
        assert!(second.turn(None).await.is_none());
        assert!(second.turn(Some(Instant::now() + Duration::from_millis(20))).await.is_none());
        assert!(other.turn(None).await.is_some(), "another lock has a line of its own");
        drop(turn);
        assert!(second.turn(None).await.is_some());
        // A wake that comes before the rest is not lost.
        lines.freed("a");
        let began = Instant::now();
        second.rest(began + Duration::from_secs(5)).await;
        assert!(began.elapsed() < Duration::from_secs(1));
        drop((first, second, other));
        let all = lines.0.lock().expect("the table");
        assert!(all.lines.is_empty() && all.standing == 0);
    }

    #[test]
    fn the_lines_end_somewhere() {
        let lines = Lines::default();
        let mut all: Vec<_> = (0..MOST).map(|_| lines.stand("a").expect("a place")).collect();
        assert!(lines.stand("b").is_none());
        all.pop();
        assert!(lines.stand("b").is_some());
    }
}
