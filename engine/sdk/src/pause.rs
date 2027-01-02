//! How long a loop of a module waits after a fault.

use std::time::Duration;

/// Waits that double from one second up to a limit, so a short fault of the database
/// costs a second, and a long one no load. `reset` after every success.
#[derive(Debug)]
pub struct Growing {
    next: Duration,
    most: Duration,
}

impl Growing {
    const FIRST: Duration = Duration::from_secs(1);

    #[must_use]
    pub fn up_to(most: Duration) -> Self {
        Self { next: Self::FIRST.min(most), most }
    }

    /// The wait for this fault. The next one is twice as long.
    pub fn after_fault(&mut self) -> Duration {
        let now = self.next;
        self.next = now.saturating_mul(2).min(self.most);
        now
    }

    pub fn reset(&mut self) {
        self.next = Self::FIRST.min(self.most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_fault_costs_a_second_and_a_long_one_no_load() {
        let mut pause = Growing::up_to(Duration::from_secs(30));
        let waits: Vec<u64> = (0..7).map(|_| pause.after_fault().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        pause.reset();
        assert_eq!(pause.after_fault().as_secs(), 1);
    }
}
